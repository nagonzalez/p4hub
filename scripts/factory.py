#!/usr/bin/env python3
"""Lightweight software factory orchestrator for p4hub.

Watches GitHub Issues labeled `ready` (strictly authored by allowlisted
maintainers), provisions an isolated git worktree per issue, runs the
containerized `pi` coding worker against Basalt (qwen4), runs the local
verification gate, and opens a GitHub Pull Request.

It also runs post-PR CI auto-recovery: open factory PRs whose GitHub Actions
checks have settled on FAILURE are automatically re-attempted by the local
worker (capped via FACTORY_MAX_PR_FIX_ATTEMPTS, tracked per PR + head SHA in
FACTORY_PR_RECOVERY_STATE_FILE), then escalated to a human (`needs-human`) if
recovery attempts are exhausted. Set FACTORY_PR_RECOVERY=false to disable.

And DIRTY-PR auto-update: open factory PRs whose mergeStateStatus turns
DIRTY (or mergeable CONFLICTING) after a sibling PR merges into main are
automatically updated by recover_dirty_prs(): origin/main is merged into the
PR branch in a detached worktree, a clean merge that passes the verification
gate is pushed immediately (zero LLM tokens), and a conflicted merge is
resolved by a conflict-resolution worker (local Basalt `pi`, cloud burst when
Basalt is offline, escalate-role cloud model on the final attempt). Attempts
are bounded per PR + origin/main SHA via FACTORY_MAX_CONFLICT_ATTEMPTS
(default 2, tracked in CONFLICT_RECOVERY_STATE_FILE); exhausted conflicts
label the linked issue `needs-human` with the conflicting files listed. Set
FACTORY_CONFLICT_RECOVERY=false to disable.

And an isolated adversarial PR review loop: once a factory PR's CI is fully
green, Gemini Neon (XHigh) reviews it read-only in a fresh `agy` context
(AGENTS.md + linked issue + PR diff only). APPROVE arms GitHub auto-merge;
REQUEST_CHANGES is sent back to the local `pi` (qwen4) worker to fix, capped
via FACTORY_MAX_REVIEW_ROUNDS and tracked in FACTORY_REVIEW_STATE_FILE. Open
PRs are reviewed concurrently (FACTORY_REVIEW_CONCURRENCY, enforced across
overlapping ticks via live "review"-tagged pr-<N>.lock counting) and in
parallel with local Basalt issue dispatch; when the local round cap is
exhausted, one
final fix round is escalated to the cloud (FACTORY_REVIEW_ESCALATE_MODEL)
before labeling needs-human. Set FACTORY_REVIEW_ENABLED=false to keep the old
immediate auto-merge behavior.

And a closed-loop review Distiller: when a factory PR that previously
received REQUEST_CHANGES is finally APPROVED, an optional, best-effort
Distiller (FACTORY_DISTILL_LESSONS, default enabled; escalate-role cloud model
with Claude fallback) folds the review findings into the budgeted
docs/LESSONS_LEARNED.md (strictly <= 80 lines) on a factory/lessons-pr-<N>
branch and opens a small `docs: distill lessons from PR #<N>` PR that goes
through normal CI + review + auto-merge. The lessons file is injected into
every `pi` / `agy` worker prompt; distillation failures (quota, model, git,
gh) are logged and swallowed so they can never fail or block the feature PR.

There is no global tick lock: each stage/item takes its own independent
non-blocking flock under FACTORY_STATE_DIR (deploy.lock, issue-<N>.lock,
pr-<N>.lock). Overlapping 60s launchd ticks therefore make progress in
parallel — a slow worker never stalls auto-deploy, Neon reviews, or
dispatch into newly freed Basalt/burst slots — while live per-tier
issue-lock counting keeps BASALT_MAX_CONCURRENCY / FACTORY_BURST_CONCURRENCY
respected across concurrent ticks.

Every dispatch tick also runs a dynamic issue dependency DAG scheduler: an
issue may be labeled `ready` immediately even when it declares upstream
directives (`Depends-On: #98`, `Blocked-By: #97, #98`) in its body. The
orchestrator builds a DAG over the open `ready` issues, holds (blocks)
every issue whose upstream dependencies are still open, dispatches the
unblocked frontier, verifies acyclicity (cycle members are labeled
`needs-human` with an explanatory comment), and can render the active DAG
as ASCII + Mermaid via `--dag`. Set FACTORY_DAG_ENABLED=false to disable.

Resilience: every tick probes BASALT_OPENAI_BASE_URL/models
(check_basalt_available(), timeout via FACTORY_BASALT_HEALTH_TIMEOUT). When
Basalt is offline the orchestrator switches to burst-only mode — all queued
ready issues (plus CI recovery and review fix commits) run on Antigravity
while quota remains above the safety floor — and resumes normal Basalt-first
routing automatically once Basalt answers HTTP 200 again. Cloud work uses two
independent `agy usage` quota pools ("Gemini Models" and "Claude and GPT
models"): select_cloud_model() prefers the Gemini model for each role and
automatically falls back to Claude Sonnet (bursts) or Claude Opus (reviews &
escalations) when the Gemini pool is exhausted or in cooldown, pausing
cleanly only when BOTH pools are unavailable.

Usage:
  varlock run -- python3 scripts/factory.py --dry-run
  varlock run -- python3 scripts/factory.py --issue 3
  varlock run -- python3 scripts/factory.py
  python3 scripts/factory.py --dag   # render the issue dependency DAG
"""

from __future__ import annotations

import argparse
import concurrent.futures
import contextlib
import fcntl
import http.client
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import threading
import time
import urllib.error
import urllib.request
from typing import TextIO
from collections.abc import Callable, Iterator
from datetime import datetime, timezone
from pathlib import Path

REPO = os.environ.get("FACTORY_REPO", "nagonzalez/p4hub")
ALLOWED_AUTHORS = {
    a.strip()
    for a in os.environ.get("FACTORY_ALLOWED_AUTHORS", "nagonzalez").split(",")
    if a.strip()
}
WORKER_IMAGE = os.environ.get("FACTORY_WORKER_IMAGE", "p4hub-worker")
BASALT_MODEL = os.environ.get("BASALT_MODEL", "qwen4")
# Local Basalt PR review fallback (used when both Gemini & Claude cloud pools
# are depleted). Single-model GPU batching drains all qwen4 work before
# switching Basalt to BASALT_REVIEW_MODEL, then drains all pending PR reviews
# before switching back to qwen4.
BASALT_REVIEW_MODEL = os.environ.get("BASALT_REVIEW_MODEL", "deepseek-review")
BASALT_REVIEW_ENABLED = os.environ.get(
    "FACTORY_BASALT_REVIEW_ENABLED", "true"
).strip().lower() not in ("false", "0")
BASALT_REVIEW_TIMEOUT_SECONDS = int(
    os.environ.get("FACTORY_BASALT_REVIEW_TIMEOUT_SECONDS", "1200")
)
BASALT_REVIEW_MAX_TOKENS = int(
    os.environ.get("FACTORY_BASALT_REVIEW_MAX_TOKENS", "4096")
)
BASALT_REVIEW_CONCURRENCY = int(
    os.environ.get("FACTORY_BASALT_REVIEW_CONCURRENCY", "1")
)
MAX_CONCURRENCY = int(os.environ.get("BASALT_MAX_CONCURRENCY", "2"))
# Shared hard cap on concurrent local Basalt workers. Gates both issue
# dispatch (process_issue in basalt mode) and review-fix workers
# (apply_review_fixes) so review_open_prs() running in parallel with
# dispatch_ready_issues() can never push total Basalt usage past
# BASALT_MAX_CONCURRENCY (AGENTS.md: never exceed hardware/quota caps).
BASALT_WORKER_SEMAPHORE = threading.BoundedSemaphore(max(1, MAX_CONCURRENCY))
MAX_RETRIES = int(os.environ.get("FACTORY_MAX_RETRIES", "2"))
WORKER_TIMEOUT_SECONDS = int(os.environ.get("FACTORY_WORKER_TIMEOUT_SECONDS", "900"))
# Phase 4 hybrid escalation: optional shell command that hands an issue off to
# a cloud engine (e.g. Antigravity `agy` + Gemini Neon). Empty = disabled.
# Receives FACTORY_ISSUE_NUMBER, FACTORY_WORKTREE, FACTORY_PROMPT_FILE in env.
ESCALATE_CMD = os.environ.get("FACTORY_ESCALATE_CMD", "").strip()

# Quota-aware overflow bursting to Antigravity CLI (`agy`) when Basalt is at capacity
AGY_BIN = os.environ.get(
    "FACTORY_AGY_BIN",
    shutil.which("agy") or str(Path.home() / ".local" / "bin" / "agy"),
)
BURST_ENABLED = os.environ.get("FACTORY_BURST_ENABLED", "true").strip().lower() not in (
    "false",
    "0",
)
# Raised default (2 -> 4): cloud burst capacity is backed by two independent
# quota pools (Gemini + Claude fallback), so larger overflow waves can drain
# faster. Override via FACTORY_BURST_CONCURRENCY.
BURST_CONCURRENCY = int(os.environ.get("FACTORY_BURST_CONCURRENCY", "4"))

# Dynamic issue dependency DAG scheduler: `ready` issues may declare upstream
# dependencies (`Depends-On: #98` / `Blocked-By: #97, #98`) and are held
# automatically until those upstreams are closed/merged. FACTORY_DAG_ENABLED=false
# restores the previous dispatch-all-ready-issues behavior.
DAG_ENABLED = os.environ.get("FACTORY_DAG_ENABLED", "true").strip().lower() not in (
    "false",
    "0",
)
# Safety cap on upstream issue fetches per tick (each open dependency's own
# directives are resolved recursively for cycle detection).
DEP_MAX_RESOLVE = max(0, int(os.environ.get("FACTORY_DEP_MAX_RESOLVE", "100")))
# Upstream issue state fetches run concurrently (parallelize-first factory).
DEP_FETCH_CONCURRENCY = max(1, int(os.environ.get("FACTORY_DEP_FETCH_CONCURRENCY", "8")))
# Basalt health probe timeout for burst-only failover when the local
# inference server (BASALT_OPENAI_BASE_URL) is offline.
BASALT_HEALTH_TIMEOUT_SECONDS = float(
    os.environ.get("FACTORY_BASALT_HEALTH_TIMEOUT", "5")
)
BURST_MODEL = os.environ.get("FACTORY_BURST_MODEL", "gemini-helium-medium")
# Claude fallback pool ("Claude and GPT models" in `agy usage`): used for
# bursts whenever the Gemini quota pool drops to/below its floor or enters
# cooldown. Review/escalation fallbacks are defined next to REVIEW_MODEL.
CLAUDE_BURST_MODEL = os.environ.get(
    "FACTORY_CLAUDE_BURST_MODEL", "claude-sonnet-5-5-medium"
)


def burst_fallback_enabled() -> tuple[bool, str]:
    """Shared gate for cloud burst dispatch: bursting is enabled only when
    FACTORY_BURST_ENABLED is true AND FACTORY_BURST_CONCURRENCY > 0.
    Used consistently by main(), recover_failed_prs(), and apply_review_fixes()."""
    if not BURST_ENABLED:
        return False, "FACTORY_BURST_ENABLED=false"
    if BURST_CONCURRENCY <= 0:
        return False, "FACTORY_BURST_CONCURRENCY <= 0"
    return True, "burst enabled"
GEMINI_MIN_QUOTA_PCT = int(os.environ.get("FACTORY_GEMINI_MIN_QUOTA_PCT", "10"))
GEMINI_COOLDOWN_SECONDS = int(os.environ.get("FACTORY_GEMINI_COOLDOWN_SECONDS", "1800"))
GEMINI_COOLDOWN_FILE = Path(
    os.environ.get("FACTORY_GEMINI_COOLDOWN_FILE", "/tmp/p4hub-gemini-cooldown.json")
)
CLAUDE_MIN_QUOTA_PCT = int(os.environ.get("FACTORY_CLAUDE_MIN_QUOTA_PCT", "10"))
CLAUDE_COOLDOWN_FILE = Path(
    os.environ.get("FACTORY_CLAUDE_COOLDOWN_FILE", "/tmp/p4hub-claude-cooldown.json")
)
# The two independent cloud quota pools reported by `agy usage`, each with its
# own cooldown file so a Gemini exhaustion never pauses Claude work (and vice
# versa).
QUOTA_POOLS = {
    "gemini": {"label": "Gemini Models", "cooldown_file": GEMINI_COOLDOWN_FILE},
    "claude": {"label": "Claude and GPT models", "cooldown_file": CLAUDE_COOLDOWN_FILE},
}

REPO_ROOT = Path(__file__).resolve().parent.parent
WORKTREES_DIR = REPO_ROOT.parent / f"{REPO_ROOT.name}-worktrees"
# Independent per-stage / per-item lock directory. A single global tick lock
# used to serialize every factory stage behind the slowest worker in a batch;
# instead each stage/item now takes its own non-blocking flock here:
#   - deploy.lock     auto-deploy (never waits on workers or reviews)
#   - issue-<N>.lock  per-issue dispatch guard; contents record the worker
#                     tier ("basalt" | "burst") for live slot counting
#   - pr-<N>.lock     per-PR guard shared by CI recovery and the review loop
# flock lives on the open file descriptor and is released by the kernel on
# exit/crash, so stale locks clean themselves up without PID tracking.
STATE_DIR = Path(os.environ.get("FACTORY_STATE_DIR", "/tmp/p4hub-factory"))
AUTO_DEPLOY = os.environ.get("FACTORY_AUTO_DEPLOY", "true").strip().lower()
AUTO_MERGE = os.environ.get("FACTORY_AUTO_MERGE", "true").strip().lower() not in (
    "false",
    "0",
)
DEPLOY_STATE_FILE = Path(os.environ.get("FACTORY_DEPLOY_STATE_FILE", "/tmp/p4hub-deployed.sha"))

# Post-PR CI auto-recovery: fix open factory PRs that fail GitHub Actions CI.
PR_RECOVERY_ENABLED = os.environ.get("FACTORY_PR_RECOVERY", "true").strip().lower() not in (
    "false",
    "0",
)
MAX_PR_FIX_ATTEMPTS = int(os.environ.get("FACTORY_MAX_PR_FIX_ATTEMPTS", "2"))
# Tracks recovery attempts per PR + head SHA so a stuck PR cannot loop forever.
PR_RECOVERY_STATE_FILE = Path(
    os.environ.get("FACTORY_PR_RECOVERY_STATE_FILE", "/tmp/p4hub-pr-recovery.json")
)
FAILED_CI_LOG_TAIL_CHARS = 2500

# DIRTY PR auto-update: when a sibling factory PR merges into main and turns
# open factory PRs mergeStateStatus=DIRTY (or mergeable=CONFLICTING), the
# orchestrator merges the latest origin/main into the PR branch itself. A
# clean `git merge --no-edit origin/main` that passes the verification gate is
# pushed immediately (zero LLM tokens); a conflicted merge is dispatched to a
# conflict-resolution worker (local Basalt `pi`, cloud burst when Basalt is
# offline, escalate-role cloud model as the final-attempt fallback). Attempts
# are tracked per PR + origin/main SHA in CONFLICT_RECOVERY_STATE_FILE, so a
# genuinely stuck conflict cannot loop forever: once
# FACTORY_MAX_CONFLICT_ATTEMPTS is exhausted the linked issue is labeled
# `needs-human` with a comment listing the conflicting files.
CONFLICT_RECOVERY_ENABLED = os.environ.get("FACTORY_CONFLICT_RECOVERY", "true").strip().lower() not in (
    "false",
    "0",
)
MAX_CONFLICT_ATTEMPTS = int(os.environ.get("FACTORY_MAX_CONFLICT_ATTEMPTS", "2"))
CONFLICT_RECOVERY_STATE_FILE = Path(
    os.environ.get("FACTORY_CONFLICT_RECOVERY_STATE_FILE", "/tmp/p4hub-pr-conflicts.json")
)
CONFLICT_DIFF_MAX_CHARS = int(os.environ.get("FACTORY_CONFLICT_DIFF_MAX_CHARS", "120000"))

# Isolated adversarial PR review: an isolated cloud reviewer (Gemini Neon
# (XHigh) preferred, Claude Opus fallback) must approve every factory PR in a
# fresh, read-only context before GitHub auto-merge is armed.
REVIEW_ENABLED = os.environ.get("FACTORY_REVIEW_ENABLED", "true").strip().lower() not in (
    "false",
    "0",
)
REVIEW_MODEL = os.environ.get("FACTORY_REVIEW_MODEL", "gemini-4-neon-medium")
MAX_REVIEW_ROUNDS = int(os.environ.get("FACTORY_MAX_REVIEW_ROUNDS", "2"))
# Number of open PRs reviewed concurrently (reviews also run in parallel with
# local Basalt issue dispatch so the GPU is never idle during ~3m Neon
# reviews). Per-PR pr-<N>.lock flocks keep distinct factory ticks from
# reviewing/fixing the same PR concurrently while distinct PRs overlap.
REVIEW_CONCURRENCY = int(os.environ.get("FACTORY_REVIEW_CONCURRENCY", "3"))
# Final-round cloud escalation: when local qwen4 exhausts MAX_REVIEW_ROUNDS on
# a PR, run one last fix round with a stronger cloud model before needs-human.
REVIEW_ESCALATE_ENABLED = os.environ.get(
    "FACTORY_REVIEW_ESCALATE_ENABLED", "true"
).strip().lower() not in ("false", "0")
REVIEW_ESCALATE_MODEL = os.environ.get(
    "FACTORY_REVIEW_ESCALATE_MODEL", "gemini-4-neon-medium"
)
# Claude fallbacks (isolated PR reviews & final escalation rounds) used when
# the Gemini quota pool is exhausted or in cooldown.
CLAUDE_REVIEW_MODEL = os.environ.get(
    "FACTORY_CLAUDE_REVIEW_MODEL", "claude-opus-5-5-medium"
)
CLAUDE_ESCALATE_MODEL = os.environ.get(
    "FACTORY_CLAUDE_ESCALATE_MODEL", "claude-opus-5-5-medium"
)
# Tracks review rounds / approved head SHA per PR so a PR cannot loop forever
# and an already-approved head SHA is never re-reviewed.
PR_REVIEW_STATE_FILE = Path(
    os.environ.get("FACTORY_REVIEW_STATE_FILE", "/tmp/p4hub-pr-reviews.json")
)

# Closed-loop review distiller: after a factory PR that previously received
# REQUEST_CHANGES is APPROVED, its review findings are distilled into the
# budgeted docs/LESSONS_LEARNED.md so local qwen4 (and cloud burst) workers
# stop repeating the same mistakes. Best-effort & non-blocking for the
# feature PR: any failure (quota, model, git, gh) is logged and swallowed.
# The distiller reuses the "escalate" cloud role (Gemini preferred, Claude
# fallback) via select_cloud_model("escalate").
DISTILL_LESSONS_ENABLED = os.environ.get(
    "FACTORY_DISTILL_LESSONS", "true"
).strip().lower() not in ("false", "0")
LESSONS_FILE = Path(
    os.environ.get("FACTORY_LESSONS_FILE", str(REPO_ROOT / "docs" / "LESSONS_LEARNED.md"))
)
LESSONS_MAX_LINES = int(os.environ.get("FACTORY_LESSONS_MAX_LINES", "80"))
# Sections docs/LESSONS_LEARNED.md must always keep (mirrors the hygiene test
# in scripts/test_factory.py); distilled output dropping any of them after
# budget truncation is rejected instead of opening a CI-breaking lessons PR.
REQUIRED_LESSONS_SECTIONS = (
    "Rust / Axum",
    "React / TypeScript",
    "Perforce / p4 -ztag",
    "Shell / Docker",
    "Factory",
)
# Cap for findings accumulated across REQUEST_CHANGES rounds before the
# closed-loop Distiller is prompted (build_distill_prompt also truncates).
FINDINGS_HISTORY_CAP = 8000
# Cross-process safety: PR_RECOVERY_STATE_FILE and PR_REVIEW_STATE_FILE are
# shared by overlapping factory ticks that recover/review DISTINCT PRs
# concurrently (guarded per item by pr-<N>.lock, never by a global lock). A
# load-once/overwrite-whole-file pattern would therefore lose updates: the
# later writer would clobber the other tick's attempt counts, review round
# counters, approved SHAs, or deferred fix verdicts. Every mutation instead
# goes through update_pr_recovery_state() / update_pr_review_state() — a
# short-lived blocking flock on a sidecar lock file + fresh load + mutate +
# atomic os.replace read-modify-write.
PR_DIFF_MAX_CHARS = int(os.environ.get("FACTORY_PR_DIFF_MAX_CHARS", "200000"))


def log(msg: str) -> None:
    ts = datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
    print(f"[{ts}] {msg}", flush=True)


# ---------------------------------------------------------------------------
# Independent per-stage / per-item locks (no global batch barrier)
# ---------------------------------------------------------------------------


def try_acquire_stage_lock(name: str, _attempts: int = 5) -> TextIO | None:
    """Non-blocking flock on STATE_DIR/<name>: return the open file handle
    (the caller must release_stage_lock() it when done) or None when another
    factory process already holds the lock. Callers must skip the stage, never
    wait on it.

    Guards against the classic flock + unlink inode race: a stale-lock prober
    (_live_stage_locks()) may unlink <name> between our open() and our
    flock(), leaving us holding the lock on an already-deleted inode while a
    NEW file sits at <name> — a second acquirer would then flock that new
    inode and double-acquire the same logical lock (double-dispatching the
    issue). After every successful flock we therefore verify that the path
    still resolves to the inode we locked (os.fstat vs os.stat) and retry on
    a fresh open whenever it does not."""
    STATE_DIR.mkdir(parents=True, exist_ok=True)
    path = STATE_DIR / name
    for _ in range(_attempts):
        fh = open(path, "a+")
        try:
            fcntl.flock(fh.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            fh.close()
            return None
        try:
            locked_ino = os.fstat(fh.fileno()).st_ino
            path_ino = os.stat(path).st_ino
        except OSError:
            locked_ino, path_ino = -1, -2
        if locked_ino == path_ino:
            return fh
        # We raced with a stale-lock cleanup (or the file vanished): drop the
        # lock on the dead inode and retry against the current path inode.
        release_stage_lock(fh)
        time.sleep(0.01)
    return None


def release_stage_lock(fh: TextIO) -> None:
    """Release a stage lock acquired with try_acquire_stage_lock(). The kernel
    also drops any flock automatically on process exit/crash, so a crashed
    worker never leaves a stuck lock behind."""
    try:
        fcntl.flock(fh.fileno(), fcntl.LOCK_UN)
    finally:
        fh.close()


@contextlib.contextmanager
def stage_lock(name: str, metadata: str = "") -> Iterator[bool]:
    """Context manager around try_acquire_stage_lock(): yields True when this
    process holds STATE_DIR/<name>, False when another factory process holds
    it (the body must then skip, never wait). `metadata` is recorded inside
    the lock file while held (used to tag issue locks with their worker tier).
    """
    fh = try_acquire_stage_lock(name)
    if fh is None:
        yield False
        return
    try:
        if metadata:
            fh.seek(0)
            fh.truncate()
            fh.write(metadata)
            fh.flush()
        yield True
    finally:
        release_stage_lock(fh)


def _live_stage_locks(pattern: str) -> list[tuple[Path, str]]:
    """Return (path, recorded metadata) for every STATE_DIR/<pattern> file
    whose flock is currently held by a live factory process; stale (unheld)
    lock files are safely removed."""
    live: list[tuple[Path, str]] = []
    if not STATE_DIR.exists():
        return live
    for path in sorted(STATE_DIR.glob(pattern)):
        try:
            fh = open(path, "a+")
        except OSError:
            continue
        try:
            try:
                fcntl.flock(fh.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                fh.seek(0)
                live.append((path, fh.read().strip()))
                continue
            # Lock was acquirable here: the owning process is gone -> the
            # metadata file is stale; remove it while still holding the lock.
            # Re-verify the path still resolves to the inode we hold before
            # unlinking, so a concurrently replaced lock file is never
            # deleted by mistake (the acquirer's post-flock inode check in
            # try_acquire_stage_lock() covers the remaining race).
            try:
                if os.fstat(fh.fileno()).st_ino == os.stat(path).st_ino:
                    path.unlink()
            except OSError:
                pass
        finally:
            fh.close()
    return live


def live_issue_locks() -> dict[int, str]:
    """Map issue numbers to their live worker tier ("basalt"/"burst") by
    probing the issue-<N>.lock flocks currently held across all concurrent
    factory ticks."""
    locks: dict[int, str] = {}
    for path, tier in _live_stage_locks("issue-*.lock"):
        match = re.fullmatch(r"issue-(\d+)\.lock", path.name)
        if match:
            locks[int(match.group(1))] = tier or "basalt"
    return locks


def count_active_issue_locks() -> dict[str, int]:
    """Live issue-worker counts per tier (local Basalt vs cloud burst) so
    overlapping ticks can refill a slot freed mid-flight on the very next
    60s tick without ever exceeding the concurrency caps."""
    counts = {"basalt": 0, "burst": 0}
    for tier in live_issue_locks().values():
        counts[tier if tier in counts else "basalt"] += 1
    return counts


def live_pr_locks() -> dict[int, str]:
    """Map PR numbers to their recorded lock metadata (e.g. "review" or
    "recovery") by probing the pr-<N>.lock flocks currently held across all
    concurrent factory ticks, mirroring live_issue_locks(). review_open_prs()
    uses this to exclude PRs already locked by another overlapping tick
    BEFORE applying the review concurrency cap, so unlocked newly opened PRs
    are never starved behind in-flight locks."""
    locks: dict[int, str] = {}
    for path, metadata in _live_stage_locks("pr-*.lock"):
        match = re.fullmatch(r"pr-(\d+)\.lock", path.name)
        if match:
            locks[int(match.group(1))] = metadata
    return locks


def count_active_review_locks() -> int:
    """Count live pr-<N>.lock flocks tagged "review", so review_open_prs()
    can cap its per-tick review dispatch to the remaining
    FACTORY_REVIEW_CONCURRENCY slots ACROSS overlapping ticks (a tick
    reviewing 3 PRs must stop a second tick from starting 3 more). CI-recovery
    locks are tagged "recovery" and untagged legacy/other locks never count
    here."""
    return sum(1 for meta in live_pr_locks().values() if meta.strip() == "review")


def run(
    cmd: list[str],
    *,
    cwd: Path | None = None,
    check: bool = True,
    capture: bool = True,
    env: dict[str, str] | None = None,
    timeout: int | None = None,
) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        cmd,
        cwd=str(cwd) if cwd else None,
        check=check,
        text=True,
        capture_output=capture,
        env=env,
        timeout=timeout,
    )


def fetch_ready_issues(issue_number: int | None = None) -> list[dict]:
    if issue_number is not None:
        res = run(
            [
                "gh",
                "issue",
                "view",
                str(issue_number),
                "--repo",
                REPO,
                "--json",
                "number,title,body,author,labels,state,comments",
            ]
        )
        issues = [json.loads(res.stdout)]
    else:
        res = run(
            [
                "gh",
                "issue",
                "list",
                "--repo",
                REPO,
                "--state",
                "open",
                "--label",
                "ready",
                "--json",
                "number,title,body,author,labels,state,comments",
            ]
        )
        issues = json.loads(res.stdout)

    eligible: list[dict] = []
    for issue in issues:
        num = issue["number"]
        author = (issue.get("author") or {}).get("login", "")
        labels = {lbl["name"] for lbl in issue.get("labels", [])}

        if issue.get("state") != "OPEN":
            print(f"[skip] #{num}: not open")
            continue
        if author not in ALLOWED_AUTHORS:
            print(f"[skip] #{num}: author '{author}' is not in ALLOWED_AUTHORS")
            continue
        if "ready" not in labels:
            print(f"[skip] #{num}: missing 'ready' label")
            continue
        if "in-progress" in labels or "needs-human" in labels:
            print(f"[skip] #{num}: already labeled in-progress or needs-human")
            continue
        if "tier:cloud" in labels:
            if ESCALATE_CMD:
                print(f"[#{num}] tier:cloud issue routed to escalation (FACTORY_ESCALATE_CMD)")
                issue["escalate_only"] = True
            else:
                print(
                    f"[skip] #{num}: labeled tier:cloud but FACTORY_ESCALATE_CMD is "
                    "not set (handle via Antigravity manually)"
                )
                continue

        # Filter comments strictly to allowlisted maintainers (anti-prompt-injection)
        safe_comments = [
            c
            for c in issue.get("comments", [])
            if (c.get("author") or {}).get("login", "") in ALLOWED_AUTHORS
        ]
        issue["comments"] = safe_comments
        eligible.append(issue)

    return eligible


# ---------------------------------------------------------------------------
# Dynamic issue dependency DAG scheduler
# ---------------------------------------------------------------------------

# Explicit dependency directives in an issue body, e.g.:
#   Depends-On: #98
#   Blocked-By: #97, #98
# (case-insensitive, tolerating markdown blockquote prefixes like "> ").
DEP_DIRECTIVE_RE = re.compile(
    r"^[ \t>]*(?:Depends[ \t-]?On|Blocked[ \t-]?By)[ \t]*:[ \t]*(.+?)[ \t]*$",
    re.IGNORECASE | re.MULTILINE,
)
# Local issue references (`#123`) inside a directive line. The negative
# lookbehind rejects cross-repo references like `other-org/other-repo#123`
# (their `#` is preceded by a word character), which must never resolve to a
# local issue of this repository.
ISSUE_REF_RE = re.compile(r"(?<![\w/])#(\d+)")

# Node statuses used by the --dag visualization and their Mermaid colors.
DAG_STATUS_COLORS = {
    "ready": "#2da44e",
    "blocked": "#d1242f",
    "in-progress": "#bf8700",
    "in-review": "#0969da",
    "merged": "#8250df",
    "cycle": "#6e40c9",
    "open": "#57606a",
}


def _strip_fenced_code(body: str) -> str:
    """Remove Markdown fenced code blocks (``` / ~~~) from an issue body so
    directive-shaped example lines inside code fences are never parsed as
    real dependency declarations."""
    lines: list[str] = []
    in_fence = False
    for line in body.splitlines():
        stripped = line.lstrip()
        if stripped.startswith("```") or stripped.startswith("~~~"):
            in_fence = not in_fence
            continue
        if not in_fence:
            lines.append(line)
    return "\n".join(lines)


def parse_issue_dependencies(body: str | None, self_number: int | None = None) -> list[int]:
    """Parse explicit dependency directives (`Depends-On:` / `Blocked-By:`)
    from an issue body.

    Only issue references on directive lines count (a stray `#123` mention in
    prose is not a dependency), directive-shaped lines inside fenced code
    blocks are ignored, and cross-repo references (`other-repo#123`) never
    resolve to local issues. Self-references, references to nonexistent
    issues (`#0`), and duplicates are ignored/collapsed, preserving
    declaration order.
    """
    deps: list[int] = []
    for match in DEP_DIRECTIVE_RE.finditer(_strip_fenced_code(body or "")):
        for ref in ISSUE_REF_RE.findall(match.group(1)):
            num = int(ref)
            if num >= 1 and num != self_number and num not in deps:
                deps.append(num)
    return deps


def fetch_issue_meta(num: int) -> dict | None:
    """Fetch {number, state, title, body, author, labels} for a single issue.

    Returns None when the issue could not be fetched (network error, 404, or
    unparseable output); callers treat None as "unknown/upstream still open"
    so an unresolvable dependency holds the issue instead of racing ahead.
    """
    res = run(
        [
            "gh",
            "issue",
            "view",
            str(num),
            "--repo",
            REPO,
            "--json",
            "number,state,title,body,author,labels",
        ],
        check=False,
    )
    if res.returncode != 0:
        return None
    try:
        issue = json.loads(res.stdout)
    except ValueError:
        return None
    issue["labels"] = {lbl["name"] for lbl in issue.get("labels", [])}
    return issue


def _is_open_issue(meta: dict | None) -> bool:
    """True when an upstream is still open (or unknown -> safe hold).

    Fails closed: an issue is only considered merged/closed when its state is
    explicitly "CLOSED"; a missing or unexpected state (or unknown metadata)
    keeps holding the downstream issue.
    """
    if meta is None:
        return True
    return (meta.get("state") or "").upper() != "CLOSED"


def _issue_author_login(issue: dict | None) -> str:
    """Extract the GitHub login of an issue/PR `author` field (empty when absent)."""
    return ((issue or {}).get("author") or {}).get("login", "")


def build_issue_dependency_graph(
    issues: list[dict],
) -> tuple[dict[int, dict], dict[int, list[int]], bool]:
    """Resolve the dependency DAG over the given `ready` issues.

    Every declared dependency is fetched concurrently; each OPEN upstream's own
    directives are resolved recursively (bounded by DEP_MAX_RESOLVE fetches)
    so transitive chains and cycles can be detected.

    Every input issue is seeded into `meta` up front (they are open by
    definition), so a `ready` issue that depends on another `ready` issue is
    never re-fetched and cycles through it cannot be missed by a failed or
    budget-cut redundant fetch. Upstream directives are expanded ONLY for
    allowlisted maintainers (public-repo trust boundary: a community-authored
    issue must not be able to forge cycles or fan out the fetch budget), while
    the upstream `state` is always honored. Every fetch is attempted at most
    once (`attempted`), and unbatched candidates beyond the fetch budget
    always set `truncated`.

    Returns (meta, deps_map, truncated):
    - meta:      {issue_number: {state, title, body, author, labels}} for the
                 input issues and every fetched dependency
    - deps_map:  {issue_number: [declared dependency numbers]}
    - truncated: True when the fetch budget cut off resolution (unresolved
                 dependencies are then treated as open -> safe hold)
    """
    meta: dict[int, dict] = {}
    deps_map: dict[int, list[int]] = {
        issue["number"]: parse_issue_dependencies(issue.get("body"), issue["number"])
        for issue in issues
    }
    # Seed meta from the input (open) issues so they are never re-fetched.
    for issue in issues:
        num = issue["number"]
        if num in meta:
            continue
        labels = issue.get("labels")
        if isinstance(labels, list):
            labels = {lbl["name"] for lbl in labels if isinstance(lbl, dict) and "name" in lbl}
        meta[num] = {
            "number": num,
            "state": issue.get("state") or "OPEN",
            "title": issue.get("title"),
            "body": issue.get("body"),
            "author": issue.get("author"),
            "labels": labels if isinstance(labels, set) else set(),
        }

    truncated = False
    frontier = sorted({dep for deps in deps_map.values() for dep in deps})
    attempted: set[int] = set()
    fetched = 0
    while True:
        candidates = [n for n in frontier if n not in meta and n not in attempted]
        if not candidates:
            break
        budget = DEP_MAX_RESOLVE - fetched
        if budget <= 0:
            truncated = True
            break
        if len(candidates) > budget:
            truncated = True
        batch = candidates[:budget]
        attempted.update(batch)
        fetched += len(batch)
        with concurrent.futures.ThreadPoolExecutor(
            max_workers=min(DEP_FETCH_CONCURRENCY, len(batch))
        ) as pool:
            for num, result in zip(batch, pool.map(fetch_issue_meta, batch)):
                if result is not None:
                    meta[num] = result
        # Expand the directives of every OPEN, allowlisted upstream for
        # transitive resolution. Non-allowlisted upstreams still hold their
        # downstream issues via `state` (safe hold), but their bodies are
        # never parsed for directives.
        expanded: list[int] = []
        for num in batch:
            m = meta.get(num)
            if m is None or not _is_open_issue(m):
                continue
            if _issue_author_login(m) not in ALLOWED_AUTHORS:
                continue
            deps_map[num] = parse_issue_dependencies(m.get("body"), num)
            expanded.extend(
                d for d in deps_map[num] if d not in meta and d not in attempted
            )
        if expanded:
            frontier = list(dict.fromkeys(frontier + expanded))
    return meta, deps_map, truncated


def detect_dependency_cycles(
    meta: dict[int, dict], deps_map: dict[int, list[int]]
) -> list[list[int]]:
    """Find dependency cycles over the resolved DAG via Tarjan's strongly
    connected components algorithm.

    Only OPEN issues carry outgoing edges (a closed/merged upstream is a leaf),
    so every strongly connected component of size >= 2 means all of its issues
    are blocked forever. Unlike a 3-color DFS back-edge scan, Tarjan's SCC
    deterministically reports EVERY cycle member regardless of traversal
    order (e.g. `4 -> [2, 5]`, `2 -> 3`, `3 -> 4`, `5 -> 2` yields the single
    component [2, 3, 4, 5]). Each cycle is returned as the sorted list of its
    member issue numbers, e.g. [98, 99] (no duplicated endpoints).
    """
    index_counter = 0
    index: dict[int, int] = {}
    lowlink: dict[int, int] = {}
    on_stack: set[int] = set()
    stack: list[int] = []
    cycles: list[list[int]] = []

    def strongconnect(node: int) -> None:
        nonlocal index_counter
        index[node] = lowlink[node] = index_counter
        index_counter += 1
        stack.append(node)
        on_stack.add(node)
        for dep in deps_map.get(node, []):
            m = meta.get(dep)
            if m is None or not _is_open_issue(m):
                continue
            if dep not in index:
                strongconnect(dep)
                lowlink[node] = min(lowlink[node], lowlink[dep])
            elif dep in on_stack:
                lowlink[node] = min(lowlink[node], index[dep])
        if lowlink[node] == index[node]:
            scc: list[int] = []
            while True:
                w = stack.pop()
                on_stack.discard(w)
                scc.append(w)
                if w == node:
                    break
            if len(scc) >= 2:
                cycles.append(sorted(scc))

    for node in sorted(deps_map):
        if node not in index:
            strongconnect(node)
    return cycles


def flag_dependency_cycles(cycles: list[list[int]], meta: dict[int, dict]) -> None:
    """Escalate cycle members to a human: one explanatory comment + the
    `needs-human` label on every issue participating in a dependency cycle.

    Idempotent & trust-boundary safe (AGENTS.md public repo rules):
    - Issues already carrying `needs-human` are never re-commented or
      re-labeled, so a flagged upstream cycle cannot spam duplicate comments
      on every subsequent tick.
    - Issues authored by non-allowlisted users (or with unknown metadata) are
      never commented on or labeled — the factory only ever writes to
      maintainer issues.

    A `ready` issue that merely depends on a flagged cycle member keeps its
    `ready` label and stays blocked (safe hold): once a human fixes the cycle
    declarations, the issue dispatches on the very next tick automatically.
    """
    flagged: set[int] = set()
    for cycle in cycles:
        path = list(dict.fromkeys(cycle))
        arrow = " -> ".join(f"#{n}" for n in path + [path[0]])
        body = (
            "Factory dependency cycle detected: this issue cannot be scheduled "
            "automatically.\n\n"
            f"Cycle: {arrow}\n\n"
            "Each issue in the cycle depends (directly or transitively) on another, "
            "so none of them can ever become unblocked. Fix the `Depends-On:` / "
            "`Blocked-By:` declarations (or close/merge one of the issues), then "
            "remove the `needs-human` label to re-queue."
        )
        for num in path:
            if num in flagged:
                continue
            flagged.add(num)
            m = meta.get(num)
            author = _issue_author_login(m)
            if m is None or author not in ALLOWED_AUTHORS:
                log(
                    f"[#{num}] Dependency cycle member authored by non-allowlisted "
                    f"user '{author or 'unknown'}'; skipping comment/label "
                    "(public-repo trust boundary)."
                )
                continue
            if "needs-human" in ((m or {}).get("labels") or set()):
                log(
                    f"[#{num}] Dependency cycle member already flagged needs-human; "
                    "not re-commenting (idempotent)."
                )
                continue
            title = (m or {}).get("title")
            log(
                f"[#{num}] Dependency cycle flagged ({arrow}"
                + (f": {title})" if title else ")")
            )
            run(
                [
                    "gh",
                    "issue",
                    "comment",
                    str(num),
                    "--repo",
                    REPO,
                    "--body",
                    body,
                ],
                check=False,
            )
            set_labels(num, add=["needs-human"])


def plan_ready_issue_dispatch(
    issues: list[dict],
) -> tuple[list[dict], list[dict], list[list[int]], dict[int, dict]]:
    """Compute the unblocked dispatch frontier over the `ready` issues.

    Read-only (gh reads only — no labels/comments are written). Returns
    (dispatchable, blocked, cycles, meta):
    - dispatchable: issues with no open (or unknown) upstream dependencies;
    - blocked:      issues held until their open dependencies merge (they keep
                    the `ready` label and are re-evaluated on every tick);
    - cycles:       dependency cycles detected (flagged via needs-human by
                    the caller when applying, never dispatched).
    """
    meta, deps_map, truncated = build_issue_dependency_graph(issues)
    if truncated:
        log(
            f"DAG scheduler: stopped resolving dependencies after {DEP_MAX_RESOLVE} "
            "fetch(es); unresolved dependencies are treated as open (safe hold)."
        )
    cycles = detect_dependency_cycles(meta, deps_map)
    cycle_nums = {n for cyc in cycles for n in cyc}
    dispatchable: list[dict] = []
    blocked: list[dict] = []
    for issue in issues:
        num = issue["number"]
        if num in cycle_nums:
            continue
        open_deps = [
            d for d in deps_map.get(num, []) if _is_open_issue(meta.get(d))
        ]
        issue["open_dependencies"] = open_deps
        (blocked if open_deps else dispatchable).append(issue)
    return dispatchable, blocked, cycles, meta


def _safe_fetch_open_factory_prs() -> list[dict]:
    """fetch_open_factory_prs() that degrades to an empty list on gh errors
    (--dag is read-only observability and must never crash on a gh failure)."""
    try:
        return fetch_open_factory_prs()
    except (subprocess.SubprocessError, OSError):
        return []


def _fetch_in_progress_issues() -> list[dict]:
    """Open issues currently labeled `in-progress` (they do not match the
    `ready` queue query), used to seed the --dag visualization."""
    try:
        res = run(
            [
                "gh",
                "issue",
                "list",
                "--repo",
                REPO,
                "--state",
                "open",
                "--label",
                "in-progress",
                "--json",
                "number,title,body,author,labels,state",
            ],
            check=False,
        )
    except (subprocess.SubprocessError, OSError):
        return []
    if res.returncode != 0:
        return []
    try:
        return json.loads(res.stdout)
    except ValueError:
        return []


def render_dependency_dag() -> str:
    """Render the active issue dependency DAG as ASCII + a Mermaid snippet.

    Nodes are the open `ready` issues, the active `in-progress` issues, the
    issues linked to open factory PRs (in-review), plus every upstream
    referenced by their `Depends-On:` / `Blocked-By:` directives. Each node is
    annotated with its factory state: ready, blocked (waiting on which
    upstreams), in-progress, in-review (open factory PR), merged (closed
    upstream), cycle, or open. The open-factory-PR listing and the
    in-progress issue listing run concurrently (parallelize-first factory).
    """
    ready = fetch_ready_issues()
    # Parallelize the two independent gh listings (parallelize-first factory).
    with concurrent.futures.ThreadPoolExecutor(max_workers=2) as pool:
        prs_future = pool.submit(_safe_fetch_open_factory_prs)
        inprog_future = pool.submit(_fetch_in_progress_issues)
        prs = prs_future.result()
        inprog = inprog_future.result()

    in_review: set[int] = set()
    for pr in prs:
        linked = linked_issue_number(pr)
        if linked is not None:
            in_review.add(linked)

    active: list[dict] = list(ready)
    seen: set[int] = {i["number"] for i in ready}
    for issue in inprog:
        num = issue.get("number")
        if num is None or num in seen:
            continue
        seen.add(num)
        active.append(issue)
    # In-review issues may carry neither `ready` nor `in-progress`: fetch the
    # ones not already covered so they are seeded into the graph. Fan these
    # fetches out concurrently (parallelize-first factory), bounded by
    # DEP_FETCH_CONCURRENCY, consistent with build_issue_dependency_graph().
    pending = sorted(in_review - seen)
    if pending:
        with concurrent.futures.ThreadPoolExecutor(
            max_workers=min(DEP_FETCH_CONCURRENCY, len(pending))
        ) as pool:
            for num, m in zip(pending, pool.map(fetch_issue_meta, pending)):
                if m is not None and _is_open_issue(m):
                    seen.add(num)
                    active.append(m)

    meta, deps_map, truncated = build_issue_dependency_graph(active)
    cycles = detect_dependency_cycles(meta, deps_map)
    cycle_nums = {n for cyc in cycles for n in cyc}
    ready_nums = {i["number"] for i in ready}
    labels_by_num = {
        i["number"]: {lbl["name"] for lbl in i.get("labels", []) if isinstance(lbl, dict)}
        for i in ready
    }

    dep_nums = {d for deps in deps_map.values() for d in deps}
    nodes = sorted(ready_nums | dep_nums | set(deps_map) | in_review)

    def status_of(num: int) -> tuple[str, list[int]]:
        if num in cycle_nums:
            return "cycle", []
        # State first: a closed upstream with a stale `in-progress` label is
        # merged, not in-progress.
        if not _is_open_issue(meta.get(num)):
            return "merged", []
        labels = labels_by_num.get(num)
        if labels is None:
            labels = (meta.get(num) or {}).get("labels") or set()
        if num in in_review:
            return "in-review", []
        if "in-progress" in labels:
            return "in-progress", []
        deps = deps_map.get(num)
        if deps:
            open_deps = [d for d in deps if _is_open_issue(meta.get(d))]
            if open_deps:
                return "blocked", open_deps
        if num not in ready_nums:
            return "open", []
        return "ready", []

    statuses = {n: status_of(n) for n in nodes}

    lines = [
        "p4hub factory dependency DAG",
        f"  repo: {REPO}",
        f"  open ready issues: {len(ready)}",
        f"  nodes: {len(nodes)} (ready issues + referenced upstreams)",
    ]
    if truncated:
        lines.append(
            "  note: dependency resolution was truncated (DEP_MAX_RESOLVE budget); "
            "unresolved dependencies are treated as open."
        )
    lines.append("")
    for n in nodes:
        st, open_deps = statuses[n]
        note = ""
        if st == "blocked":
            note = "  (waiting on " + ", ".join(f"#{d}" for d in open_deps) + ")"
        elif n in in_review:
            note = "  (open factory PR)"
        lines.append(f"  #{n:<6} [{st}]{note}")

    edges = [
        (n, d)
        for n in sorted(deps_map)
        for d in sorted(deps_map[n])
    ]
    if edges:
        lines.append("")
        lines.append("Edges (issue --> upstream dependency):")
        for n, d in edges:
            lines.append(f"  #{n} --> #{d}")

    lines.append("")
    lines.append("Mermaid:")
    lines.append("```mermaid")
    lines.append("graph TD")
    for n in nodes:
        st = statuses[n][0]
        css = st.replace("-", "_")
        lines.append(f'  i{n}["#{n} {st}"]:::{css}')
    for n, d in edges:
        lines.append(f"  i{n} --> i{d}")
    used = sorted({statuses[n][0] for n in nodes})
    for st in used:
        lines.append(
            f"  classDef {st.replace('-', '_')} fill:{DAG_STATUS_COLORS.get(st, '#57606a')},color:#fff"
        )
    lines.append("```")
    return "\n".join(lines)


def lessons_prompt_block() -> str:
    """Compact "Lessons Learned" section injected into EVERY `pi` / `agy`
    worker prompt: the contents of docs/LESSONS_LEARNED.md (strictly <= 80
    lines, so injecting them is cheap), or an explicit read instruction when
    the file is unavailable/empty."""
    try:
        text = LESSONS_FILE.read_text().strip()
    except OSError:
        text = ""
    if not text:
        return (
            "\n\n## Lessons Learned\n"
            "Read docs/LESSONS_LEARNED.md before starting and apply every lesson "
            "in it.\n"
        )
    return (
        "\n\n## Lessons Learned (docs/LESSONS_LEARNED.md — apply ALL of these)\n"
        f"{text}\n"
    )


def build_prompt(issue: dict, retry_error: str | None = None) -> str:
    comments_text = ""
    if issue.get("comments"):
        formatted = "\n\n".join(
            f"Comment by @{c['author']['login']}:\n{c['body']}"
            for c in issue["comments"]
        )
        comments_text = f"\n\n## Maintainer Comments\n{formatted}"

    retry_text = ""
    if retry_error:
        retry_text = (
            "\n\n## Previous Verification Failure (Fix This)\n"
            f"```\n{retry_error}\n```"
        )

    return (
        f"You are working on GitHub Issue #{issue['number']} in {REPO}.\n"
        "Follow AGENTS.md strictly. Only edit files inside the current repository directory.\n"
        "Do NOT run git commit or git push — the host orchestrator handles git & PR creation.\n\n"
        f"## Issue #{issue['number']}: {issue['title']}\n\n"
        f"{issue.get('body', '').strip()}"
        f"{comments_text}"
        f"{retry_text}"
        f"{lessons_prompt_block()}\n"
        "Implement the requested changes cleanly, keep edits focused, and summarize what you changed."
    )


def run_verification_gate(worktree: Path) -> tuple[bool, str]:
    errors: list[str] = []

    # 1. Hygiene & secret check
    for forbidden in (".env", ".env.local"):
        if (worktree / forbidden).exists():
            errors.append(f"Forbidden secret file exists in worktree: {forbidden}")
    if not (worktree / ".env.schema").exists():
        errors.append("Missing .env.schema")

    # 2. Python syntax check (if scripts/*.py exist)
    scripts_dir = worktree / "scripts"
    if scripts_dir.is_dir():
        py_files = sorted(scripts_dir.glob("*.py"))
        if py_files:
            env = {**os.environ, "PYTHONDONTWRITEBYTECODE": "1"}
            res = run(
                ["python3", "-m", "py_compile", *[str(p) for p in py_files]],
                cwd=worktree,
                check=False,
                env=env,
            )
            if res.returncode != 0:
                errors.append(f"py_compile failed:\n{res.stderr or res.stdout}")

    # 3. Backend (Rust) + Frontend (React/Vite) verification inside worker container
    #    Auto-run `cargo fmt --all` first so host-side cloud burst workers
    #    (which do not have rustfmt locally) never fail on formatting whitespace.
    gate_cmd = (
        "set -e; "
        "if [ -f backend/Cargo.toml ]; then "
        "  (cd backend && cargo fmt --all && cargo fmt --all -- --check && cargo clippy --all-targets -- -D warnings && cargo test); "
        "fi; "
        "if [ -f frontend/package.json ]; then "
        "  (cd frontend && pnpm install --silent --store-dir /pnpm-store && pnpm run typecheck && pnpm run test && pnpm run build); "
        "fi"
    )
    res = run(
        [
            "docker",
            "run",
            "--rm",
            "--entrypoint",
            "bash",
            "-e",
            "CI=true",
            "-e",
            "CARGO_TARGET_DIR=/cargo-target",
            "-v",
            "p4hub-cargo-registry:/usr/local/cargo/registry",
            "-v",
            "p4hub-cargo-target:/cargo-target",
            "-v",
            "p4hub-pnpm-store:/pnpm-store",
            "-v",
            f"{worktree}:/workspace",
            WORKER_IMAGE,
            "-lc",
            gate_cmd,
        ],
        check=False,
    )
    if res.returncode != 0:
        errors.append(f"Container verification gate failed:\n{(res.stderr or res.stdout)[-2000:]}")

    if errors:
        return False, "\n".join(errors)
    return True, "All local verification checks passed."


def parse_pool_quota_pcts(usage_output: str) -> dict[str, tuple[int | None, int | None]]:
    """Parse remaining quota percentages for every `agy usage` pool.

    Handles both pools reported by `agy usage`, e.g.:
        Gemini Models          Five Hour Limit Remaining  74%   2026-12-24 23:46 PST
        Claude and GPT models  Weekly Limit Remaining     100%

    Returns {"gemini": (five_hour_pct, weekly_pct), "claude": (five_hour_pct,
    weekly_pct)} where each percentage is None when the line was not reported.
    """
    pcts: dict[str, tuple[int | None, int | None]] = {p: (None, None) for p in QUOTA_POOLS}
    for line in usage_output.splitlines():
        pool = next(
            (name for name, cfg in QUOTA_POOLS.items() if cfg["label"] in line), None
        )
        if pool is None:
            continue
        m = re.search(r"(\d+)%", line)
        if not m:
            continue
        pct = int(m.group(1))
        five_hr, weekly = pcts[pool]
        if "Five Hour" in line:
            five_hr = pct
        elif "Weekly" in line:
            weekly = pct
        pcts[pool] = (five_hr, weekly)
    return pcts


def cloud_pool_for_model(model: str) -> str:
    """Map a cloud model name to its quota pool key ("claude" vs "gemini")."""
    return "claude" if model.startswith("claude") else "gemini"


def record_pool_cooldown(pool: str, reason: str, seconds: int = GEMINI_COOLDOWN_SECONDS) -> None:
    """Record a cooldown for one quota pool (its own file, never the other's)."""
    resume_at = time.time() + seconds
    payload = {
        "resume_at": resume_at,
        "resume_at_iso": datetime.fromtimestamp(resume_at, timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "reason": reason[:300],
    }
    try:
        QUOTA_POOLS[pool]["cooldown_file"].write_text(json.dumps(payload, indent=2) + "\n")
    except OSError:
        pass


def _pool_cooldown_message(pool: str) -> str | None:
    """Return a cooldown message if `pool` is still cooling down; clear the
    pool's cooldown file when the cooldown has expired."""
    cooldown_file = QUOTA_POOLS[pool]["cooldown_file"]
    if not cooldown_file.exists():
        return None
    try:
        data = json.loads(cooldown_file.read_text())
        resume_at = float(data.get("resume_at", 0))
        if time.time() < resume_at:
            return (
                f"{QUOTA_POOLS[pool]['label']} in cooldown until "
                f"{data.get('resume_at_iso', '?')} ({data.get('reason', '')})"
            )
        cooldown_file.unlink(missing_ok=True)
    except (OSError, ValueError):
        pass
    return None


def select_cloud_model(role: str) -> tuple[str | None, str]:
    """Pick the cloud model for a factory role across both quota pools.

    Roles and preferred/fallback models:
    - "burst":    FACTORY_BURST_MODEL -> FACTORY_CLAUDE_BURST_MODEL
    - "review":   FACTORY_REVIEW_MODEL -> FACTORY_CLAUDE_REVIEW_MODEL
    - "escalate": FACTORY_REVIEW_ESCALATE_MODEL -> FACTORY_CLAUDE_ESCALATE_MODEL

    A pool is usable when it is not in cooldown and both its reported 5-hour
    and weekly remaining percentages are above its floor
    (FACTORY_GEMINI_MIN_QUOTA_PCT / FACTORY_CLAUDE_MIN_QUOTA_PCT). The Gemini
    model is always preferred; when the Gemini pool is exhausted or cooling
    down the factory falls back to the Claude pool, and only pauses cleanly
    (model is None) when BOTH pools are unavailable.

    Returns (model, note): a human-readable selection/fallback note describing
    the chosen model & pool, or (None, reason) when both pools are down.
    """
    gemini_model, claude_model = {
        "burst": (BURST_MODEL, CLAUDE_BURST_MODEL),
        "review": (REVIEW_MODEL, CLAUDE_REVIEW_MODEL),
        "escalate": (REVIEW_ESCALATE_MODEL, CLAUDE_ESCALATE_MODEL),
    }[role]

    if not Path(AGY_BIN).exists():
        return None, f"agy binary not found at {AGY_BIN}"
    res = run([AGY_BIN, "usage"], check=False)
    if res.returncode != 0:
        return None, f"agy usage check failed: {(res.stderr or res.stdout).strip()[:200]}"
    pcts = parse_pool_quota_pcts(res.stdout)

    notes: list[str] = []
    for pool, model in (("gemini", gemini_model), ("claude", claude_model)):
        label = QUOTA_POOLS[pool]["label"]
        floor = GEMINI_MIN_QUOTA_PCT if pool == "gemini" else CLAUDE_MIN_QUOTA_PCT
        cooldown_msg = _pool_cooldown_message(pool)
        if cooldown_msg:
            notes.append(cooldown_msg)
            continue
        five_hr, weekly = pcts[pool]
        if five_hr is None and weekly is None:
            notes.append(f"could not parse {label} quota from `agy usage`")
            continue
        if (
            (five_hr is not None and five_hr <= floor)
            or (weekly is not None and weekly <= floor)
        ):
            notes.append(
                f"{label} quota low ({five_hr}% 5h, {weekly}% weekly, floor {floor}%)"
            )
            continue
        if pool == "claude" and notes:
            return model, f"{'; '.join(notes)}; falling back to {model} ({five_hr}% 5h)"
        return model, f"{label} quota ok (5h={five_hr}%, weekly={weekly}%); using {model}"

    return None, "; ".join(notes) or "both cloud quota pools unavailable"


def check_basalt_available() -> tuple[bool, str]:
    """Probe `{BASALT_OPENAI_BASE_URL}/models` with a short timeout.

    Returns (True, "ok") on HTTP 200; (False, reason) on connection error,
    DNS failure, timeout, or any non-200 status. Used to decide whether the
    factory runs Basalt-first routing or burst-only cloud mode.
    """
    base_url = os.environ.get("BASALT_OPENAI_BASE_URL", "").strip()
    if not base_url:
        return False, "BASALT_OPENAI_BASE_URL is not set"
    url = f"{base_url.rstrip('/')}/models"
    headers: dict[str, str] = {}
    api_key = os.environ.get("BASALT_API_KEY", "").strip()
    if api_key:
        headers["Authorization"] = f"Bearer {api_key}"
    if not base_url.startswith(("http://", "https://")):
        return False, f"invalid BASALT_OPENAI_BASE_URL (missing http(s):// scheme): {base_url}"
    try:
        req = urllib.request.Request(url, headers=headers, method="GET")
        with urllib.request.urlopen(req, timeout=BASALT_HEALTH_TIMEOUT_SECONDS) as resp:
            status = getattr(resp, "status", resp.getcode())
            if status == 200:
                return True, "ok"
            return False, f"HTTP {status} from {url}"
    except urllib.error.HTTPError as exc:
        return False, f"HTTP {exc.code} from {url}"
    except urllib.error.URLError as exc:
        return False, f"connection error: {exc.reason}"
    except http.client.HTTPException as exc:
        return False, f"malformed HTTP response from {url}: {exc}"
    except (TimeoutError, OSError, ValueError) as exc:
        return False, f"probe failed: {exc}"


def is_quota_error(text: str) -> bool:
    lowered = text.lower()
    return any(
        token in lowered
        for token in ("quota", "rate limit", "429", "resource exhausted", "limit reached", "too many requests")
    )


def run_cloud_burst(issue: dict, worktree: Path, prompt: str, model: str) -> tuple[bool, str, bool]:
    """Run an overflow issue on the selected cloud model via `agy -p`.

    Returns (ok, output, quota_exhausted). On a quota error the model's own
    pool cooldown is recorded, so only that pool pauses and the other pool
    keeps serving bursts/reviews.
    """
    num = issue["number"]
    pool = cloud_pool_for_model(model)
    label = QUOTA_POOLS[pool]["label"]
    log(f"[#{num}] Bursting to Antigravity ({model}, {label} pool)...")
    try:
        res = run(
            [
                AGY_BIN,
                "--mode",
                "auto",
                "--sandbox",
                "--model",
                model,
                "-p",
                prompt,
            ],
            cwd=worktree,
            check=False,
            timeout=WORKER_TIMEOUT_SECONDS,
        )
    except subprocess.TimeoutExpired:
        log(f"[#{num}] Cloud burst timed out after {WORKER_TIMEOUT_SECONDS}s.")
        return False, f"Cloud burst timed out after {WORKER_TIMEOUT_SECONDS}s.", False
    combined = f"{res.stdout or ''}\n{res.stderr or ''}".strip()
    if res.returncode != 0:
        if is_quota_error(combined):
            record_pool_cooldown(pool, combined)
            log(f"[#{num}] {label} quota exhausted; entering cooldown and returning issue to ready queue.")
            return False, combined, True
        return False, (res.stderr or res.stdout or "agy exited non-zero").strip(), False
    return True, (res.stdout or "").strip(), False


def run_escalation(issue: dict, worktree: Path, prompt: str) -> tuple[bool, str]:
    """Hand an issue off to the configured cloud escalation command.

    The prompt is written to a temp file and the command is invoked with
    FACTORY_ISSUE_NUMBER, FACTORY_WORKTREE, and FACTORY_PROMPT_FILE in its
    environment. The command is executed through a shell.
    """
    num = issue["number"]
    log(f"[#{num}] Escalating via FACTORY_ESCALATE_CMD...")
    fd, prompt_path = tempfile.mkstemp(prefix=f"p4hub-issue-{num}-", suffix=".md")
    try:
        with os.fdopen(fd, "w") as fh:
            fh.write(prompt)
        env = {
            **os.environ,
            "FACTORY_ISSUE_NUMBER": str(num),
            "FACTORY_WORKTREE": str(worktree),
            "FACTORY_PROMPT_FILE": prompt_path,
        }
        res = subprocess.run(
            ESCALATE_CMD,
            shell=True,
            cwd=str(worktree),
            env=env,
            text=True,
            capture_output=True,
        )
        if res.returncode != 0:
            detail = (res.stderr or res.stdout or "escalation command exited non-zero").strip()
            log(f"[#{num}] Escalation command failed: {detail[:300]}")
            return False, f"Escalation command failed:\n{detail[-2000:]}"
        return True, (res.stdout or "").strip()
    finally:
        try:
            os.unlink(prompt_path)
        except OSError:
            pass


def set_labels(issue_num: int, add: list[str] | None = None, remove: list[str] | None = None) -> None:
    cmd = ["gh", "issue", "edit", str(issue_num), "--repo", REPO]
    for lbl in add or []:
        cmd.extend(["--add-label", lbl])
    for lbl in remove or []:
        cmd.extend(["--remove-label", lbl])
    run(cmd, check=False)


def arm_auto_merge(
    pr_ref: str,
    *,
    label: str,
    cwd: Path | None = None,
    auto_ok_msg: str | None = None,
    fail_prefix: str = "Could not arm auto-merge",
) -> bool:
    """Arm GitHub auto-merge (squash) on a PR, falling back to an immediate
    squash-merge when GitHub rejects `--auto` because the PR is already in
    clean status (e.g. approved with all CI checks green).

    Returns True if auto-merge was armed or the PR was merged immediately.
    """
    am_res = run(
        [
            "gh",
            "pr",
            "merge",
            pr_ref,
            "--repo",
            REPO,
            "--auto",
            "--squash",
            "--delete-branch",
        ],
        cwd=cwd,
        check=False,
    )
    if am_res.returncode == 0:
        log(f"[{label}] {auto_ok_msg or f'Armed GitHub auto-merge (squash) on {pr_ref}.'}")
        return True

    err_text = f"{am_res.stderr or ''}\n{am_res.stdout or ''}".strip()
    if "in clean status" in err_text.lower():
        log(
            f"[{label}] PR is already in clean status; "
            f"performing immediate squash-merge on {pr_ref}."
        )
        merge_res = run(
            [
                "gh",
                "pr",
                "merge",
                pr_ref,
                "--repo",
                REPO,
                "--squash",
                "--delete-branch",
            ],
            cwd=cwd,
            check=False,
        )
        if merge_res.returncode == 0:
            log(f"[{label}] Immediately squash-merged {pr_ref} (clean status fallback).")
            return True
        merge_err = f"{merge_res.stderr or ''}\n{merge_res.stdout or ''}".strip()
        log(f"[{label}] Immediate squash-merge failed on {pr_ref}: {merge_err[:200]}")
        return False

    log(f"[{label}] {fail_prefix}: {err_text[:200]}")
    return False


def process_issue(issue: dict) -> bool:
    """Dispatch one issue guarded by its own non-blocking per-issue lock
    (issue-<N>.lock, tagged with the worker tier for live slot counting) so
    overlapping ticks can never double-dispatch the same issue while
    unrelated issues run fully concurrently."""
    num = issue["number"]
    tier = (
        "burst"
        if issue.get("worker_mode") == "gemini_burst" or issue.get("escalate_only")
        else "basalt"
    )
    with stage_lock(f"issue-{num}.lock", metadata=tier) as acquired:
        if not acquired:
            log(
                f"[#{num}] Issue already has a live worker in another factory "
                "tick (issue lock held); skipping this tick."
            )
            return True
        return _process_issue_locked(issue)


def _process_issue_locked(issue: dict) -> bool:
    num = issue["number"]
    title = issue["title"]
    branch = f"factory/issue-{num}"
    worktree = WORKTREES_DIR / f"issue-{num}"
    print(f"[#{num}] Starting: {title}")

    set_labels(num, add=["in-progress"])
    WORKTREES_DIR.mkdir(parents=True, exist_ok=True)

    try:
        # Ensure fresh origin/main and clean worktree
        run(["git", "fetch", "origin", "main"], cwd=REPO_ROOT)
        if worktree.exists():
            run(["git", "worktree", "remove", "--force", str(worktree)], cwd=REPO_ROOT, check=False)
        run(["git", "branch", "-D", branch], cwd=REPO_ROOT, check=False)
        run(
            ["git", "worktree", "add", "-b", branch, str(worktree), "origin/main"],
            cwd=REPO_ROOT,
        )

        retry_error: str | None = None
        last_summary = ""
        verified = False
        escalated = False
        bursted = False
        prompt = build_prompt(issue)

        if issue.get("worker_mode") == "gemini_burst":
            burst_model = issue.get("burst_model") or BURST_MODEL
            for attempt in range(1, MAX_RETRIES + 1):
                prompt = build_prompt(issue, retry_error=retry_error)
                ok, summary, quota_hit = run_cloud_burst(issue, worktree, prompt, burst_model)
                if quota_hit:
                    # Leave `ready` intact so Basalt picks it up once a local slot opens
                    set_labels(num, remove=["in-progress"])
                    return True
                last_summary = summary
                if not ok:
                    retry_error = summary
                    print(f"[#{num}] Cloud burst error: {retry_error[:300]}")
                    continue
                ok, gate_msg = run_verification_gate(worktree)
                if ok:
                    verified = True
                    bursted = True
                    print(f"[#{num}] Verification gate passed after cloud burst.")
                    break
                retry_error = gate_msg
                print(f"[#{num}] Verification gate failed after cloud burst: {gate_msg}")
        elif issue.get("escalate_only"):
            # tier:cloud with FACTORY_ESCALATE_CMD configured: skip local worker.
            ok, summary = run_escalation(issue, worktree, prompt)
            escalated = ok
            last_summary = summary
            if ok:
                ok, gate_msg = run_verification_gate(worktree)
                if ok:
                    verified = True
                    print(f"[#{num}] Verification gate passed after escalation.")
                else:
                    retry_error = gate_msg
                    print(f"[#{num}] Verification gate failed after escalation: {gate_msg}")
        else:
            for attempt in range(1, MAX_RETRIES + 1):
                print(f"[#{num}] Running pi worker (attempt {attempt}/{MAX_RETRIES})...")
                prompt = build_prompt(issue, retry_error=retry_error)
                container_name = f"p4hub-worker-issue-{num}-a{attempt}"
                # Gate the local Basalt worker behind the shared concurrency cap
                # so review-fix workers running in parallel never push total
                # Basalt usage past BASALT_MAX_CONCURRENCY.
                with BASALT_WORKER_SEMAPHORE:
                    try:
                        worker_res = run(
                            [
                                "docker",
                                "run",
                                "--rm",
                                "--name",
                                container_name,
                                "-e",
                                "BASALT_API_KEY",
                                "-e",
                                "BASALT_OPENAI_BASE_URL",
                                "-e",
                                "CARGO_TARGET_DIR=/cargo-target",
                                "-v",
                                "p4hub-cargo-registry:/usr/local/cargo/registry",
                                "-v",
                                "p4hub-cargo-target:/cargo-target",
                                "-v",
                                f"{worktree}:/workspace",
                                WORKER_IMAGE,
                                "--offline",
                                "--no-session",
                                "--provider",
                                "basalt",
                                "--model",
                                BASALT_MODEL,
                                "-p",
                                prompt,
                            ],
                            check=False,
                            timeout=WORKER_TIMEOUT_SECONDS,
                        )
                    except subprocess.TimeoutExpired:
                        run(["docker", "rm", "-f", container_name], check=False)
                        retry_error = f"Worker timed out after {WORKER_TIMEOUT_SECONDS}s."
                        log(f"[#{num}] {retry_error}")
                        continue
                last_summary = (worker_res.stdout or "").strip()
                if worker_res.returncode != 0:
                    retry_error = (worker_res.stderr or worker_res.stdout or "Worker exited non-zero").strip()
                    print(f"[#{num}] Worker error: {retry_error[:300]}")
                    continue

                ok, gate_msg = run_verification_gate(worktree)
                if ok:
                    verified = True
                    print(f"[#{num}] Verification gate passed.")
                    break
                retry_error = gate_msg
                print(f"[#{num}] Verification gate failed: {gate_msg}")

            # Phase 4: local retries exhausted -> optionally escalate to cloud.
            if not verified and ESCALATE_CMD:
                log(
                    f"[#{num}] Local worker exhausted {MAX_RETRIES} retries; "
                    "escalating to cloud engine."
                )
                ok, summary = run_escalation(issue, worktree, build_prompt(issue, retry_error=retry_error))
                escalated = ok
                if ok:
                    last_summary = summary
                    ok, gate_msg = run_verification_gate(worktree)
                    if ok:
                        verified = True
                        print(f"[#{num}] Verification gate passed after escalation.")
                    else:
                        retry_error = gate_msg
                        print(f"[#{num}] Verification gate failed after escalation: {gate_msg}")

        # Check if worker actually changed anything
        status = run(["git", "status", "--porcelain"], cwd=worktree).stdout.strip()
        if not verified or not status:
            reason = retry_error or "Worker made no file changes."
            print(f"[#{num}] Failed: {reason}")
            set_labels(num, add=["needs-human"], remove=["in-progress"])
            run(
                [
                    "gh",
                    "issue",
                    "comment",
                    str(num),
                    "--repo",
                    REPO,
                    "--body",
                    f"Factory worker could not complete this issue automatically:\n\n```\n{reason[:1500]}\n```",
                ],
                check=False,
            )
            return False

        # Commit, push, and open PR from the host (container never holds git/gh creds)
        run(["git", "add", "-A"], cwd=worktree)
        commit_msg = f"feat: {title} (#{num})"
        run(["git", "commit", "-m", commit_msg], cwd=worktree)
        run(["git", "push", "-u", "origin", branch], cwd=worktree)

        if bursted:
            burst_model_used = issue.get("burst_model") or BURST_MODEL
            pool_label = QUOTA_POOLS[cloud_pool_for_model(burst_model_used)]["label"]
            engine_note = (
                f"Overflow-bursted to Antigravity (`{burst_model_used}`, {pool_label} pool) "
                "while Basalt was at capacity.\n\n"
            )
        elif escalated:
            engine_note = "Escalated to the cloud engine via `FACTORY_ESCALATE_CMD` after local retries were exhausted.\n\n"
        else:
            engine_note = f"Automated PR created by `scripts/factory.py` using `pi` + Basalt (`{BASALT_MODEL}`).\n\n"
        pr_body = (
            f"Closes #{num}\n\n"
            f"{engine_note}"
            f"### Worker Summary\n{last_summary[:3000] or '(no summary returned)'}\n"
        )
        pr_res = run(
            [
                "gh",
                "pr",
                "create",
                "--repo",
                REPO,
                "--head",
                branch,
                "--base",
                "main",
                "--title",
                commit_msg,
                "--body",
                pr_body,
            ],
            cwd=worktree,
        )
        pr_url = pr_res.stdout.strip()
        print(f"[#{num}] Opened PR: {pr_url}")
        if AUTO_MERGE and REVIEW_ENABLED:
            log(
                f"[#{num}] Review loop enabled; auto-merge deferred until the isolated "
                "cloud reviewer approves this PR."
            )
        elif AUTO_MERGE:
            arm_auto_merge(
                pr_url,
                label=f"#{num}",
                cwd=worktree,
                auto_ok_msg=f"Enabled GitHub auto-merge (squash) on {pr_url}",
                fail_prefix="Could not enable auto-merge",
            )
        set_labels(num, remove=["in-progress", "ready"])
        return True

    finally:
        if worktree.exists():
            run(["git", "worktree", "remove", "--force", str(worktree)], cwd=REPO_ROOT, check=False)


# ---------------------------------------------------------------------------
# Post-PR GitHub Actions CI auto-recovery
# ---------------------------------------------------------------------------


def _read_json_dict(state_file: Path) -> dict:
    """Load a JSON object state file, degrading to {} on any error."""
    if not state_file.exists():
        return {}
    try:
        data = json.loads(state_file.read_text())
        return data if isinstance(data, dict) else {}
    except (OSError, ValueError):
        return {}


def _locked_update_state_file(state_file: Path, mutate: Callable[[dict], None]) -> None:
    """Cross-process-safe read-modify-write of a shared JSON state file.

    Overlapping factory ticks mutate PR_RECOVERY_STATE_FILE /
    PR_REVIEW_STATE_FILE concurrently for DISTINCT PRs (per-item pr-<N>.lock
    guards, never a global lock), so a load-once/overwrite-whole-file pattern
    would lose updates. Every mutation therefore takes a short-lived
    BLOCKING flock on a sidecar lock file, freshly loads the state from disk,
    applies `mutate`, and atomically replaces the state file (temp file in
    the state file's parent dir + os.replace). The critical section is one
    tiny JSON file, so blocking here never becomes a batch barrier, and a
    crash mid-write can never leave a partial file behind.
    """
    try:
        state_file.parent.mkdir(parents=True, exist_ok=True)
        lock_path = state_file.with_name(state_file.name + ".lock")
        with open(lock_path, "a+") as lock_fh:
            fcntl.flock(lock_fh.fileno(), fcntl.LOCK_EX)
            try:
                state = _read_json_dict(state_file)
                mutate(state)
                fd, tmp_name = tempfile.mkstemp(
                    dir=str(state_file.parent),
                    prefix=f".{state_file.name}.",
                    suffix=".tmp",
                )
                try:
                    with os.fdopen(fd, "w") as fh:
                        fh.write(json.dumps(state, indent=2) + "\n")
                    os.replace(tmp_name, state_file)
                finally:
                    try:
                        os.unlink(tmp_name)
                    except OSError:
                        pass
            finally:
                fcntl.flock(lock_fh.fileno(), fcntl.LOCK_UN)
    except OSError:
        pass


def load_pr_recovery_state() -> dict:
    """Load {"<pr_number>@<head_sha>": attempt_count} from the temp state file."""
    return _read_json_dict(PR_RECOVERY_STATE_FILE)


def update_pr_recovery_state(mutate: Callable[[dict], None]) -> None:
    """Apply `mutate` to the recovery state under a cross-process lock (fresh
    load + atomic replace), so overlapping ticks recovering DIFFERENT PRs can
    never clobber each other's attempt counters."""
    _locked_update_state_file(PR_RECOVERY_STATE_FILE, mutate)


def is_lessons_pr(pr: dict) -> bool:
    """True for Distiller-generated `factory/lessons-pr-<N>` docs PRs, which
    flow through the same CI + isolated review loop as feature PRs."""
    return str(pr.get("headRefName", "")).startswith("factory/lessons-pr-")


def fetch_open_factory_prs() -> list[dict]:
    """Open PRs on factory branches (feature `factory/issue-<N>` and Distiller
    `factory/lessons-pr-<N>` docs PRs) strictly authored by allowlisted maintainers."""
    res = run(
        [
            "gh",
            "pr",
            "list",
            "--repo",
            REPO,
            "--state",
            "open",
            "--json",
            "number,title,url,body,headRefName,headRefOid,author,statusCheckRollup,mergeStateStatus,mergeable,isDraft",
            "--limit",
            "100",
        ]
    )
    prs: list[dict] = []
    for pr in json.loads(res.stdout):
        if pr.get("isDraft"):
            continue
        author = (pr.get("author") or {}).get("login", "")
        branch = pr.get("headRefName", "")
        if author not in ALLOWED_AUTHORS:
            continue
        if not (branch.startswith("factory/issue-") or branch.startswith("factory/lessons-pr-")):
            continue
        prs.append(pr)
    return prs


def _check_is_failed(entry: dict) -> bool:
    """A completed check counts as failed on FAILURE conclusion / status."""
    if entry.get("__typename") == "StatusContext":
        return (entry.get("state") or "").upper() == "FAILURE"
    return (entry.get("conclusion") or "").upper() == "FAILURE"


def _check_is_pending(entry: dict) -> bool:
    if entry.get("__typename") == "StatusContext":
        return (entry.get("state") or "").upper() in ("PENDING", "EXPECTED")
    return (entry.get("conclusion") or "").upper() in (
        "QUEUED",
        "IN_PROGRESS",
        "WAITING",
        "PENDING",
        "REQUESTED",
    )


def pr_has_settled_ci_failure(pr: dict) -> bool:
    """True when a check has completed FAILURE and nothing is still running."""
    rollup = [c for c in (pr.get("statusCheckRollup") or []) if c]
    if any(_check_is_failed(c) for c in rollup):
        return not any(_check_is_pending(c) for c in rollup)
    return False


def failed_run_ids(pr: dict) -> list[str]:
    """Extract GitHub Actions run ids from failed check detail URLs."""
    run_ids: list[str] = []
    for entry in pr.get("statusCheckRollup") or []:
        if not entry or not _check_is_failed(entry):
            continue
        m = re.search(r"/actions/runs/(\d+)", entry.get("detailsUrl") or "")
        if m and m.group(1) not in run_ids:
            run_ids.append(m.group(1))
    return run_ids


def fetch_failed_ci_log(run_ids: list[str], branch: str) -> str:
    """Fetch failed CI logs via `gh run view --log-failed`, truncated cleanly."""
    chunks: list[str] = []
    for run_id in run_ids[:2]:
        res = run(
            ["gh", "run", "view", run_id, "--repo", REPO, "--log-failed"],
            check=False,
        )
        if res.returncode == 0 and (res.stdout or "").strip():
            chunks.append(res.stdout.strip())
        else:
            chunks.append(
                f"(could not fetch log for run {run_id}: "
                f"{(res.stderr or res.stdout or '').strip()[:300]})"
            )
    if not chunks:
        # Fallback: discover the most recent failed run for the branch
        res = run(
            [
                "gh",
                "run",
                "list",
                "--repo",
                REPO,
                "--branch",
                branch,
                "--limit",
                "5",
                "--json",
                "databaseId,conclusion",
            ],
            check=False,
        )
        if res.returncode == 0:
            try:
                runs = json.loads(res.stdout)
                failed = [r for r in runs if (r.get("conclusion") or "") == "FAILURE"]
                for r in failed[:2]:
                    vres = run(
                        ["gh", "run", "view", str(r["databaseId"]), "--repo", REPO, "--log-failed"],
                        check=False,
                    )
                    if vres.returncode == 0:
                        chunks.append(vres.stdout.strip())
            except (ValueError, KeyError):
                pass
    log_text = "\n\n".join(chunks).strip()
    return log_text[-FAILED_CI_LOG_TAIL_CHARS:]


def linked_issue_number(pr: dict) -> int | None:
    m = re.search(r"factory/issue-(\d+)", pr.get("headRefName", ""))
    if m:
        return int(m.group(1))
    m = re.search(r"Closes #(\d+)", pr.get("body") or "")
    return int(m.group(1)) if m else None


def build_recovery_prompt(
    pr: dict,
    ci_log: str,
    issue_num: int | None,
    attempt: int,
    retry_error: str | None = None,
) -> str:
    retry_text = ""
    if retry_error:
        retry_text = (
            "\n\n## Previous Fix Failure (Fix This Too)\n"
            f"```\n{retry_error}\n```"
        )
    issue_ref = f" (originating issue #{issue_num})" if issue_num else ""
    return (
        f"You are fixing failing GitHub Actions CI on an existing factory PR{issue_ref} "
        f"in {REPO}.\n"
        "Follow AGENTS.md strictly. Only edit files inside the current repository directory.\n"
        "Do NOT run git commit or git push — the host orchestrator handles git.\n\n"
        f"## PR: {pr['title']}\n"
        f"Branch: {pr['headRefName']}\n\n"
        "## Task\n"
        "The CI checks on this PR failed. Diagnose the failure from the CI log below, "
        "fix the root cause in the repository, and keep the change minimal and focused.\n"
        "All existing tests must keep passing (the full verification gate runs next).\n\n"
        f"## Failed CI Log (last {FAILED_CI_LOG_TAIL_CHARS} chars)\n"
        f"```\n{ci_log or '(log unavailable — infer failure from the code and repository state)'}\n```"
        f"{retry_text}"
        f"{lessons_prompt_block()}\n"
        f"Recovery attempt {attempt}/{MAX_PR_FIX_ATTEMPTS}.\n"
        "Summarize what you changed and why it fixes the CI failure."
    )


def escalate_pr_to_human(pr: dict, reason: str) -> None:
    """Comment on the PR and mark the linked issue `needs-human` to stop the loop."""
    pr_num = pr["number"]
    issue_num = linked_issue_number(pr)
    body = (
        "Factory CI auto-recovery exhausted its attempts for this PR. "
        "Handing off to a human maintainer.\n\n"
        f"```\n{reason[:1500]}\n```"
    )
    run(
        ["gh", "pr", "comment", str(pr_num), "--repo", REPO, "--body", body],
        check=False,
    )
    if issue_num:
        set_labels(issue_num, add=["needs-human"])
        log(f"[PR #{pr_num}] Linked issue #{issue_num} labeled needs-human.")
    log(f"[PR #{pr_num}] Escalated to human after exhausting recovery attempts.")


def recover_failed_prs() -> bool:
    """Post-PR CI auto-recovery: fix open factory PRs failing GitHub Actions.

    Each failing PR is guarded by its own non-blocking pr-<N>.lock (shared
    with the review loop) so two factory ticks can never recover/review the
    same PR concurrently, while distinct PRs recover concurrently.

    Attempt counts are tracked per PR + head SHA in PR_RECOVERY_STATE_FILE.
    Once FACTORY_MAX_PR_FIX_ATTEMPTS is exhausted for a given head SHA the PR
    is escalated to a human (PR comment + `needs-human` on the linked issue)
    so the loop cannot run forever.
    """
    if not PR_RECOVERY_ENABLED:
        log("PR recovery: disabled (FACTORY_PR_RECOVERY=false); skipping.")
        return True
    if basalt_review_active():
        log(
            f"PR recovery: deferring {BASALT_MODEL} CI fixes while "
            f"{BASALT_REVIEW_MODEL} batch is active on Basalt."
        )
        return True

    try:
        prs = fetch_open_factory_prs()
    except subprocess.CalledProcessError as exc:
        log(f"PR recovery: could not list PRs: {(exc.stderr or exc.stdout or '').strip()[:200]}")
        return False

    failing = [pr for pr in prs if pr_has_settled_ci_failure(pr)]
    if not failing:
        log(f"PR recovery: {len(prs)} open factory PR(s), no settled CI failures.")
        return True

    all_ok = True
    for pr in failing:
        num = pr["number"]
        with stage_lock(f"pr-{num}.lock", metadata="recovery") as acquired:
            if not acquired:
                log(
                    f"[PR #{num}] CI recovery already running in another "
                    "factory tick (PR lock held); skipping this tick."
                )
                continue
            branch = pr["headRefName"]
            head_sha = pr.get("headRefOid") or "unknown"
            key = f"{num}@{head_sha}"
            attempts = int(load_pr_recovery_state().get(key, 0))
            url = pr.get("url", "")

            if attempts >= MAX_PR_FIX_ATTEMPTS:
                escalate_pr_to_human(
                    pr,
                    f"Recovery attempted {attempts} time(s) for head {head_sha[:12]} "
                    f"without producing a green fix.",
                )
                continue

            # Basalt health gate: when the local inference server is offline,
            # fix commits fall back to a cloud burst (Gemini pool preferred, Claude
            # pool fallback, if enabled and either quota is available); otherwise
            # skip this PR cleanly without burning an attempt, until Basalt or
            # quota comes back.
            basalt_ok, basalt_msg = check_basalt_available()
            cloud_fallback_model: str | None = None
            if not basalt_ok:
                burst_ok, burst_msg = burst_fallback_enabled()
                if not burst_ok:
                    log(
                        f"[PR #{num}] Basalt unavailable ({basalt_msg}); skipping CI recovery "
                        f"({burst_msg}) until Basalt is back online."
                    )
                    continue
                burst_model, quota_msg = select_cloud_model("burst")
                if burst_model is None:
                    log(
                        f"[PR #{num}] Basalt unavailable ({basalt_msg}) and cloud burst "
                        f"unavailable ({quota_msg}); skipping CI recovery until Basalt or "
                        "quota is available."
                    )
                    continue
                cloud_fallback_model = burst_model
                log(
                    f"[PR #{num}] Basalt unavailable ({basalt_msg}); falling back to cloud "
                    f"burst for the CI recovery fix commit — {quota_msg}."
                )

            log(f"[PR #{num}] CI failure detected on {branch}; attempting recovery "
                f"(attempt {attempts + 1}/{MAX_PR_FIX_ATTEMPTS}).")
            ci_log = fetch_failed_ci_log(failed_run_ids(pr), branch)

            worktree = WORKTREES_DIR / f"pr-{num}"
            WORKTREES_DIR.mkdir(parents=True, exist_ok=True)
            retry_error: str | None = None
            fixed = False
            quota_aborted = False
            prev_attempts = attempts
            try:
                run(["git", "fetch", "origin", branch], cwd=REPO_ROOT)
                if worktree.exists():
                    run(["git", "worktree", "remove", "--force", str(worktree)], cwd=REPO_ROOT, check=False)
                run(
                    ["git", "worktree", "add", "--detach", str(worktree), f"origin/{branch}"],
                    cwd=REPO_ROOT,
                )

                for attempt in range(attempts + 1, MAX_PR_FIX_ATTEMPTS + 1):
                    attempts = attempt
                    _k, _a = key, attempts
                    update_pr_recovery_state(lambda s: s.update({_k: _a}))

                    prompt = build_recovery_prompt(
                        pr, ci_log, linked_issue_number(pr), attempt, retry_error=retry_error
                    )
                    if cloud_fallback_model:
                        ok, output, quota_hit = run_cloud_burst(
                            {"number": num}, worktree, prompt, cloud_fallback_model
                        )
                        if quota_hit:
                            log(
                                f"[PR #{num}] Cloud quota hit during recovery; cooldown "
                                "recorded. Skipping until quota replenishes."
                            )
                            quota_aborted = True
                            break
                        worker_rc = 0 if ok else 1
                        worker_err = output
                    else:
                        container_name = f"p4hub-worker-issue-{num}-a{attempt}"
                        try:
                            worker_res = run(
                                [
                                    "docker",
                                    "run",
                                    "--rm",
                                    "--name",
                                    container_name,
                                    "-e",
                                    "BASALT_API_KEY",
                                    "-e",
                                    "BASALT_OPENAI_BASE_URL",
                                    "-e",
                                    "CARGO_TARGET_DIR=/cargo-target",
                                    "-v",
                                    "p4hub-cargo-registry:/usr/local/cargo/registry",
                                    "-v",
                                    "p4hub-cargo-target:/cargo-target",
                                    "-v",
                                    f"{worktree}:/workspace",
                                    WORKER_IMAGE,
                                    "--offline",
                                    "--no-session",
                                    "--provider",
                                    "basalt",
                                    "--model",
                                    BASALT_MODEL,
                                    "-p",
                                    prompt,
                                ],
                                check=False,
                                timeout=WORKER_TIMEOUT_SECONDS,
                            )
                        except subprocess.TimeoutExpired:
                            run(["docker", "rm", "-f", container_name], check=False)
                            retry_error = f"Worker timed out after {WORKER_TIMEOUT_SECONDS}s."
                            log(f"[#{num}] {retry_error}")
                            continue
                        worker_rc = worker_res.returncode
                        worker_err = (
                            worker_res.stderr or worker_res.stdout or "Worker exited non-zero"
                        ).strip()
                    if worker_rc != 0:
                        retry_error = worker_err
                        log(f"[PR #{num}] Recovery worker error: {retry_error[:300]}")
                        continue

                    ok, gate_msg = run_verification_gate(worktree)
                    if ok:
                        diff = run(["git", "status", "--porcelain"], cwd=worktree).stdout.strip()
                        if not diff:
                            retry_error = "Worker produced no changes."
                            log(f"[PR #{num}] {retry_error}")
                            continue
                        run(["git", "add", "-A"], cwd=worktree)
                        run(
                            [
                                "git",
                                "commit",
                                "-m",
                                f"fix: CI auto-recovery for {branch}",
                            ],
                            cwd=worktree,
                        )
                        push_res = run(["git", "push", "origin", f"HEAD:{branch}"], cwd=worktree, check=False)
                        if push_res.returncode != 0:
                            retry_error = f"git push failed: {(push_res.stderr or push_res.stdout).strip()[:300]}"
                            log(f"[PR #{num}] {retry_error}")
                            continue
                        log(f"[PR #{num}] Pushed CI fix to {branch}; GitHub Actions will re-run.")
                        if AUTO_MERGE:
                            arm_auto_merge(
                                url,
                                label=f"PR #{num}",
                                auto_ok_msg="Re-armed GitHub auto-merge (squash).",
                                fail_prefix="Could not re-arm auto-merge",
                            )
                        # Head SHA changed: clear stale attempt counters for this PR
                        _prefix = f"{num}@"
                        update_pr_recovery_state(
                            lambda s: [
                                s.pop(k, None)
                                for k in [k for k in s if k.startswith(_prefix)]
                            ]
                        )
                        fixed = True
                        break
                    retry_error = gate_msg
                    log(f"[PR #{num}] Local verification gate failed: {gate_msg[:300]}")
            finally:
                if worktree.exists():
                    run(["git", "worktree", "remove", "--force", str(worktree)], cwd=REPO_ROOT, check=False)

            if quota_aborted:
                # Cloud quota was exhausted mid-recovery: roll the attempt counter
                # back so the cooldown does not burn a recovery attempt, then skip
                # this PR cleanly until Basalt or quota comes back.
                attempts = prev_attempts
                _k, _a = key, attempts
                update_pr_recovery_state(
                    lambda s: s.update({_k: _a}) if _a else s.pop(_k, None)
                )
                continue

            if not fixed:
                escalate_pr_to_human(
                    pr,
                    retry_error or f"Recovery failed for head {head_sha[:12]}.",
                )
                all_ok = False

    return all_ok


# ---------------------------------------------------------------------------
# DIRTY PR auto-update: merge origin/main into conflicting factory PRs
# ---------------------------------------------------------------------------


def pr_is_dirty(pr: dict) -> bool:
    """True when GitHub reports the PR branch conflicts with main and cannot
    merge as-is (mergeStateStatus `DIRTY` or mergeable `CONFLICTING`)."""
    if (pr.get("mergeStateStatus") or "").upper() == "DIRTY":
        return True
    return (pr.get("mergeable") or "").upper() == "CONFLICTING"


def load_pr_conflict_state() -> dict:
    """Load {"<pr_number>@<main_sha>": {"attempts": int, "files": [...]}} from
    the conflict state file (bounded per-PR + origin/main-SHA tracker)."""
    return _read_json_dict(CONFLICT_RECOVERY_STATE_FILE)


def update_pr_conflict_state(mutate: Callable[[dict], None]) -> None:
    """Apply `mutate` to the conflict state under a cross-process lock (fresh
    load + atomic replace), so overlapping ticks updating DISTINCT PRs can
    never clobber each other's attempt counters."""
    _locked_update_state_file(CONFLICT_RECOVERY_STATE_FILE, mutate)


def build_conflict_prompt(
    pr: dict,
    files: list[str],
    main_sha: str,
    attempt: int,
    diff_context: str,
    retry_error: str | None = None,
) -> str:
    """Build the conflict-resolution worker prompt: conflicted file list +
    merge diff context, with both sides (PR feature + latest origin/main)
    required to survive the resolution."""
    retry_text = ""
    if retry_error:
        retry_text = (
            "\n\n## Previous Resolution Failure (Fix This Too)\n"
            f"```\n{retry_error[:4000]}\n```"
        )
    files_list = "\n".join(f"- {f}" for f in files) or "- (could not enumerate; inspect git status in the worktree)"
    if len(diff_context) > CONFLICT_DIFF_MAX_CHARS:
        diff_context = diff_context[:CONFLICT_DIFF_MAX_CHARS] + "\n\n... (diff context truncated) ..."
    return (
        f"You are resolving a git merge conflict between an existing factory PR branch "
        f"and the latest origin/main in {REPO}.\n"
        "Follow AGENTS.md strictly. Only edit files inside the current repository directory.\n"
        "Do NOT run git commit or git push — the host orchestrator handles git.\n\n"
        f"## PR: {pr.get('title', '')}\n"
        f"Branch: {pr.get('headRefName', '')}\n"
        f"Merging origin/main ({main_sha[:12]}) into this branch.\n\n"
        "## Task\n"
        "A `git merge --no-edit origin/main` in your worktree stopped with conflicts. "
        "Resolve EVERY conflicted file below by integrating BOTH sides: keep the PR's "
        "feature changes AND the latest origin/main changes, remove all conflict "
        "markers, and keep the result minimal and focused (multi-commit-server "
        "conventions and the p4 -ztag parser rules in AGENTS.md still apply).\n\n"
        f"## Conflicted files\n{files_list}\n\n"
        f"## Merge diff context (last {CONFLICT_DIFF_MAX_CHARS} chars)\n"
        f"```\n{diff_context or '(no diff context captured)'}\n```"
        f"{retry_text}"
        f"{lessons_prompt_block()}\n"
        f"Conflict-resolution attempt {attempt}/{MAX_CONFLICT_ATTEMPTS}.\n"
        "All existing tests must keep passing (the full verification gate runs next).\n"
        "Summarize how you resolved each conflicted file."
    )


def escalate_conflict_to_human(pr: dict, files: list[str], reason: str) -> None:
    """Stop the conflict loop: comment the conflicting files on the linked
    issue (or the PR when there is none) and label the linked issue
    `needs-human` so a human maintainer rebases the branch."""
    num = pr["number"]
    issue_num = linked_issue_number(pr)
    files_list = "\n".join(f"- {f}" for f in files[:50]) or "- (conflicting files could not be enumerated)"
    body = (
        "Factory conflict auto-resolution exhausted its attempts merging "
        f"origin/main into `{pr.get('headRefName', '?')}`. "
        "Handing off to a human maintainer.\n\n"
        f"## Conflicting files\n{files_list[:2000]}\n\n"
        f"```\n{reason[:1200]}\n```"
    )
    if issue_num:
        run(
            ["gh", "issue", "comment", str(issue_num), "--repo", REPO, "--body", body],
            check=False,
        )
        set_labels(issue_num, add=["needs-human"])
        log(f"[PR #{num}] Linked issue #{issue_num} labeled needs-human (conflict resolution).")
    else:
        run(
            ["gh", "pr", "comment", str(num), "--repo", REPO, "--body", body],
            check=False,
        )
    log(f"[PR #{num}] Escalated DIRTY-PR conflict to a human after exhausting attempts.")


def recover_dirty_prs() -> bool:
    """Auto-update open factory PRs that went DIRTY after a sibling PR merged:
    merge the latest origin/main into each branch (clean merge pushed with
    zero LLM tokens, conflicted merge resolved by a worker), verified and
    re-armed for auto-merge.

    Each PR is guarded by its own non-blocking pr-<N>.lock (shared with CI
    recovery and the review loop) so the same PR is never updated twice
    concurrently while distinct PRs update concurrently — DIRTY recovery
    never serializes behind reviews or issue dispatch (parallelize-first).

    Attempts are tracked per PR + origin/main SHA in
    CONFLICT_RECOVERY_STATE_FILE, bounded by FACTORY_MAX_CONFLICT_ATTEMPTS;
    exhausted conflicts are escalated (`needs-human` + conflicting-files
    comment) so the loop cannot run forever.
    """
    if not CONFLICT_RECOVERY_ENABLED:
        log("Conflict recovery: disabled (FACTORY_CONFLICT_RECOVERY=false); skipping.")
        return True
    if basalt_review_active():
        log(
            f"Conflict recovery: deferring {BASALT_MODEL} conflict fixes while "
            f"{BASALT_REVIEW_MODEL} batch is active on Basalt."
        )
        return True

    try:
        prs = fetch_open_factory_prs()
    except subprocess.CalledProcessError as exc:
        log(f"Conflict recovery: could not list PRs: {(exc.stderr or exc.stdout or '').strip()[:200]}")
        return False

    dirty = [pr for pr in prs if pr_is_dirty(pr)]
    if not dirty:
        log(f"Conflict recovery: {len(prs)} open factory PR(s), none DIRTY against main.")
        return True

    fetch_main = run(["git", "fetch", "origin", "main"], cwd=REPO_ROOT, check=False)
    if fetch_main.returncode != 0:
        log("Conflict recovery: git fetch origin main failed; skipping this tick.")
        return False
    main_sha = run(
        ["git", "rev-parse", "origin/main"], cwd=REPO_ROOT, check=False
    ).stdout.strip()
    if not main_sha:
        log("Conflict recovery: could not resolve origin/main SHA; skipping this tick.")
        return False
    log(
        f"Conflict recovery: {len(dirty)} DIRTY PR(s) to update against "
        f"origin/main {main_sha[:12]}."
    )

    all_ok = True
    for pr in dirty:
        num = pr["number"]
        with stage_lock(f"pr-{num}.lock", metadata="conflict") as acquired:
            if not acquired:
                log(
                    f"[PR #{num}] Conflict recovery skipped (PR lock held by the "
                    "review/CI-recovery loop in another factory tick); retry next tick."
                )
                continue
            try:
                ok = _recover_dirty_pr_locked(pr, main_sha)
            except Exception as exc:
                # One failing PR must never abort the batch or crash main().
                log(
                    f"[PR #{num}] Conflict recovery error: "
                    f"{type(exc).__name__}: {exc}"
                )
                ok = False
            if not ok:
                all_ok = False
    return all_ok


def _recover_dirty_pr_locked(pr: dict, main_sha: str) -> bool:
    """Merge origin/main into one DIRTY PR branch inside a detached worktree.

    Clean merges are verified and pushed immediately (zero LLM tokens);
    conflicted merges dispatch a conflict-resolution worker (local Basalt,
    cloud burst when Basalt is offline, escalate-role cloud model on the
    final attempt) before the same verification gate + push. Returns True
    when the branch was updated (or cleanly skipped for capacity reasons)."""
    num = pr["number"]
    branch = pr["headRefName"]
    url = pr.get("url", "")
    key = f"{num}@{main_sha}"
    entry = load_pr_conflict_state().get(key) or {}
    attempts = int(entry.get("attempts", 0))
    last_files = [str(f) for f in (entry.get("files") or [])]

    if attempts >= MAX_CONFLICT_ATTEMPTS:
        if entry.get("escalated"):
            log(
                f"[PR #{num}] Conflict resolution already escalated to human for "
                f"main {main_sha[:12]}; skipping."
            )
            return False
        escalate_conflict_to_human(
            pr,
            last_files,
            f"Conflict resolution attempted {attempts} time(s) against main "
            f"{main_sha[:12]} without producing a mergeable branch.",
        )
        _k, _a, _f = key, attempts, last_files
        update_pr_conflict_state(
            lambda s: s.update({_k: {"attempts": _a, "files": _f, "escalated": True}})
        )
        return False

    log(
        f"[PR #{num}] DIRTY against origin/main {main_sha[:12]}; merging {branch} "
        f"in a detached worktree."
    )
    worktree = WORKTREES_DIR / f"pr-conflict-{num}"
    WORKTREES_DIR.mkdir(parents=True, exist_ok=True)
    retry_error: str | None = None
    conflicting_files = last_files
    diff_context = ""
    prev_attempts = attempts

    try:
        run(["git", "fetch", "origin", branch], cwd=REPO_ROOT)
        if worktree.exists():
            run(["git", "worktree", "remove", "--force", str(worktree)], cwd=REPO_ROOT, check=False)
        run(
            ["git", "worktree", "add", "--detach", str(worktree), f"origin/{branch}"],
            cwd=REPO_ROOT,
        )

        merge_res = run(["git", "merge", "--no-edit", "origin/main"], cwd=worktree, check=False)
        if merge_res.returncode == 0:
            # Clean auto-merge: zero LLM tokens needed — verify and push.
            ok, gate_msg = run_verification_gate(worktree)
            if ok:
                log(
                    f"[PR #{num}] Clean auto-merge of origin/main passed the "
                    f"verification gate; pushing {branch} (no worker needed)."
                )
                push_res = run(["git", "push", "origin", f"HEAD:{branch}"], cwd=worktree, check=False)
                if push_res.returncode != 0:
                    detail = (push_res.stderr or push_res.stdout or "git push failed").strip()
                    log(f"[PR #{num}] {detail[:300]}")
                    return False
                was_approved = bool(
                    pr.get("headRefOid")
                    and (load_pr_review_state().get(str(num)) or {}).get("approved_sha")
                    == pr.get("headRefOid")
                )
                if AUTO_MERGE and (not REVIEW_ENABLED or was_approved):
                    arm_auto_merge(
                        url,
                        label=f"PR #{num}",
                        auto_ok_msg="Re-armed GitHub auto-merge (squash) after conflict-free main update.",
                        fail_prefix="Could not re-arm auto-merge after main update",
                    )
                elif AUTO_MERGE and REVIEW_ENABLED:
                    log(
                        f"[PR #{num}] Updated branch cleanly; deferring auto-merge "
                        "until isolated cloud reviewer approves the PR."
                    )
                _prefix = f"{num}@"
                update_pr_conflict_state(
                    lambda s: [
                        s.pop(k, None)
                        for k in [k for k in s if k.startswith(_prefix)]
                    ]
                )
                return True
            retry_error = f"Clean merge of origin/main failed the verification gate:\n{gate_msg}"
            log(f"[PR #{num}] {retry_error[:300]}")
        else:
            u_res = run(
                ["git", "diff", "--name-only", "--diff-filter=U"],
                cwd=worktree,
                check=False,
            )
            conflicting_files = [f for f in (u_res.stdout or "").split() if f]
            diff_res = run(["git", "diff"], cwd=worktree, check=False)
            diff_context = (diff_res.stdout or "").strip()
            log(
                f"[PR #{num}] Merge conflict on "
                f"{', '.join(conflicting_files[:8]) or '(unknown files)'}; "
                "dispatching conflict-resolution worker."
            )

        # Worker tier selection (before any attempt counter is consumed):
        # local Basalt `pi` preferred; cloud burst when Basalt is offline;
        # escalate-role cloud model as the final-attempt fallback.
        cloud_model: str | None = None
        basalt_ok, basalt_msg = check_basalt_available()
        if not basalt_ok:
            burst_ok, burst_msg = burst_fallback_enabled()
            if burst_ok:
                cloud_model, quota_msg = select_cloud_model("burst")
                if cloud_model:
                    log(
                        f"[PR #{num}] Basalt unavailable ({basalt_msg}); resolving the "
                        f"conflict on cloud burst — {quota_msg}."
                    )
            if cloud_model is None and attempts + 1 >= MAX_CONFLICT_ATTEMPTS:
                cloud_model, esc_msg = select_cloud_model("escalate")
                if cloud_model:
                    log(
                        f"[PR #{num}] Final conflict attempt with Basalt unavailable "
                        f"({basalt_msg}) and burst unavailable ({burst_msg}); "
                        f"escalating to cloud model {cloud_model}."
                    )
            if cloud_model is None:
                log(
                    f"[PR #{num}] Basalt unavailable ({basalt_msg}) and cloud fallback "
                    f"unavailable ({burst_msg}); skipping conflict recovery until "
                    "capacity returns (no attempt consumed)."
                )
                return True

        for attempt in range(attempts + 1, MAX_CONFLICT_ATTEMPTS + 1):
            attempts = attempt
            _k, _a, _f = key, attempts, conflicting_files
            update_pr_conflict_state(lambda s: s.update({_k: {"attempts": _a, "files": _f}}))

            prompt = build_conflict_prompt(
                pr, conflicting_files, main_sha, attempt, diff_context, retry_error=retry_error
            )
            if cloud_model:
                ok, output, quota_hit = run_cloud_burst(
                    {"number": num}, worktree, prompt, cloud_model
                )
                if quota_hit:
                    log(
                        f"[PR #{num}] Cloud quota hit during conflict resolution; "
                        "cooldown recorded. Skipping until quota replenishes."
                    )
                    # Roll the attempt counter back so the cooldown does not
                    # burn a conflict-resolution attempt.
                    _k, _a = key, prev_attempts
                    update_pr_conflict_state(
                        lambda s: s.update({_k: {"attempts": _a, "files": conflicting_files}})
                        if _a
                        else s.pop(_k, None)
                    )
                    return True
                worker_rc, worker_err = (0, output) if ok else (1, output)
            else:
                # Gate behind the shared Basalt concurrency cap so conflict
                # workers respect BASALT_MAX_CONCURRENCY alongside dispatch
                # and review-fix workers running in parallel.
                with BASALT_WORKER_SEMAPHORE:
                    worker_rc, worker_err = run_pi_worker(
                        prompt,
                        worktree,
                        f"p4hub-worker-pr-{num}-conflict-a{attempt}",
                    )
            if worker_rc != 0:
                retry_error = worker_err
                log(f"[PR #{num}] Conflict-resolution worker error: {retry_error[:300]}")
                continue

            ok, gate_msg = run_verification_gate(worktree)
            if not ok:
                retry_error = gate_msg
                log(f"[PR #{num}] Verification gate failed after conflict resolution: {gate_msg[:300]}")
                continue

            diff = run(["git", "status", "--porcelain"], cwd=worktree).stdout.strip()
            if not diff:
                retry_error = "Conflict-resolution worker produced no changes."
                log(f"[PR #{num}] {retry_error}")
                continue
            marker_check = run(["git", "diff", "--check"], cwd=worktree, check=False)
            if marker_check.returncode != 0 and "leftover conflict marker" in (
                (marker_check.stdout or "") + (marker_check.stderr or "")
            ).lower():
                retry_error = (
                    "Leftover git conflict markers detected:\n"
                    f"{(marker_check.stdout or marker_check.stderr or '').strip()[:1500]}"
                )
                log(f"[PR #{num}] {retry_error[:300]}")
                continue
            run(["git", "add", "-A"], cwd=worktree)
            run(
                [
                    "git",
                    "commit",
                    "-m",
                    f"merge: resolve conflicts with origin/main for {branch}",
                ],
                cwd=worktree,
            )
            push_res = run(["git", "push", "origin", f"HEAD:{branch}"], cwd=worktree, check=False)
            if push_res.returncode != 0:
                retry_error = f"git push failed: {(push_res.stderr or push_res.stdout).strip()[:300]}"
                log(f"[PR #{num}] {retry_error}")
                continue
            log(f"[PR #{num}] Pushed conflict resolution to {branch}; CI will re-run.")
            if AUTO_MERGE and not REVIEW_ENABLED:
                arm_auto_merge(
                    url,
                    label=f"PR #{num}",
                    auto_ok_msg="Re-armed GitHub auto-merge (squash) after conflict resolution.",
                    fail_prefix="Could not re-arm auto-merge after conflict resolution",
                )
            elif AUTO_MERGE and REVIEW_ENABLED:
                log(
                    f"[PR #{num}] Deferred auto-merge after worker conflict edits "
                    "until isolated cloud reviewer approves the new head SHA."
                )
            # Head SHA changed: clear stale attempt counters for this PR.
            _prefix = f"{num}@"
            update_pr_conflict_state(
                lambda s: [
                    s.pop(k, None)
                    for k in [k for k in s if k.startswith(_prefix)]
                ]
            )
            return True

        escalate_conflict_to_human(
            pr,
            conflicting_files,
            retry_error or f"Conflict resolution failed against main {main_sha[:12]}.",
        )
        _k, _a, _f = key, attempts, conflicting_files
        update_pr_conflict_state(
            lambda s: s.update({_k: {"attempts": _a, "files": _f, "escalated": True}})
        )
        return False
    finally:
        if worktree.exists():
            run(["git", "worktree", "remove", "--force", str(worktree)], cwd=REPO_ROOT, check=False)


# ---------------------------------------------------------------------------
# Isolated Gemini Neon (XHigh) PR review-and-fix loop
# ---------------------------------------------------------------------------


def load_pr_review_state() -> dict:
    """Load {"<pr_number>": {"rounds": int, "approved_sha": str, "last_reviewed_sha": str}}."""
    return _read_json_dict(PR_REVIEW_STATE_FILE)


def update_pr_review_state(mutate: Callable[[dict], None]) -> None:
    """Apply `mutate` to the review state under a cross-process lock (fresh
    load + atomic replace), so overlapping ticks reviewing DIFFERENT PRs can
    never clobber each other's round counters, approved SHAs, or deferred fix
    verdicts (and concurrent review threads within one tick serialize on the
    same sidecar flock)."""
    _locked_update_state_file(PR_REVIEW_STATE_FILE, mutate)


def pr_ci_all_success(pr: dict) -> bool:
    """True when every statusCheckRollup entry completed with SUCCESS (none pending/failed)."""
    for entry in pr.get("statusCheckRollup") or []:
        if not entry:
            continue
        if entry.get("__typename") == "StatusContext":
            if (entry.get("state") or "").upper() != "SUCCESS":
                return False
        elif (entry.get("conclusion") or "").upper() != "SUCCESS":
            return False
    return True


def fetch_linked_issue(pr: dict) -> dict | None:
    """Fetch the PR's linked issue, but only when authored by an allowlisted maintainer."""
    num = linked_issue_number(pr)
    if num is None:
        return None
    res = run(
        ["gh", "issue", "view", str(num), "--repo", REPO, "--json", "number,title,body,author"],
        check=False,
    )
    if res.returncode != 0:
        return None
    try:
        issue = json.loads(res.stdout)
    except ValueError:
        return None
    if (issue.get("author") or {}).get("login", "") not in ALLOWED_AUTHORS:
        return None
    return issue


NOISY_DIFF_FILENAMES = {
    "Cargo.lock",
    "pnpm-lock.yaml",
    "package-lock.json",
    "yarn.lock",
}
NOISY_DIFF_SUFFIXES = (".svg", ".snap", ".min.js", ".min.css")


def strip_noisy_diff_sections(diff: str) -> str:
    """Replace lockfile and generated asset hunks in a unified diff with a
    1-line note so reviewers spend tokens on source code, not lockfile churn."""
    if not diff or "diff --git " not in diff:
        return diff
    parts = re.split(r"(?m)^(?=diff --git )", diff)
    kept: list[str] = []
    for part in parts:
        if not part:
            continue
        first_line = part.splitlines()[0]
        m = re.match(r"^diff --git a/\S+ b/(\S+)", first_line)
        if m:
            path = m.group(1)
            base = path.rsplit("/", 1)[-1]
            if base in NOISY_DIFF_FILENAMES or base.endswith(NOISY_DIFF_SUFFIXES):
                kept.append(f"{first_line}\n# [diff omitted for reviewer speed: {path}]\n")
                continue
        kept.append(part)
    return "".join(kept).strip()


def fetch_pr_diff(pr_num: int) -> str:
    """Fetch `gh pr diff`, stripping lockfiles/generated noise and truncating
    safely so a huge diff cannot blow up the prompt."""
    res = run(["gh", "pr", "diff", str(pr_num), "--repo", REPO], check=False)
    if res.returncode != 0:
        return f"(could not fetch PR diff: {(res.stderr or res.stdout).strip()[:300]})"
    diff = strip_noisy_diff_sections((res.stdout or "").strip())
    if len(diff) > PR_DIFF_MAX_CHARS:
        diff = diff[:PR_DIFF_MAX_CHARS] + "\n\n... (diff truncated for reviewer safety) ..."
    return diff or "(empty diff)"


def build_review_prompt(pr: dict, issue: dict, diff: str) -> str:
    """Build the isolated reviewer prompt: AGENTS.md + linked issue + PR diff ONLY."""
    agents_md = ""
    agents_path = REPO_ROOT / "AGENTS.md"
    if agents_path.exists():
        try:
            agents_md = agents_path.read_text()[:20000]
        except OSError:
            agents_md = ""
    issue_body = (issue.get("body") or "").strip()[:20000]
    return (
        "You are an isolated, adversarial code reviewer for the p4hub repository. "
        "This is a fresh read-only review: do not modify any files.\n\n"
        "## Repository Standards (AGENTS.md)\n"
        f"{agents_md or '(AGENTS.md unavailable)'}\n\n"
        f"## Linked Issue #{issue['number']}: {issue['title']}\n{issue_body}\n\n"
        f"## PR: {pr['title']} (branch {pr.get('headRefName', '')})\n\n"
        "## PR Diff\n```diff\n"
        f"{diff}\n```\n\n"
        "Review the diff adversarially against the linked issue, the AGENTS.md "
        "standards, and general correctness/security. Respond with ONLY a strict "
        "JSON object (no prose) in exactly this shape:\n"
        '{"verdict": "APPROVE" | "REQUEST_CHANGES", "summary": "...", '
        '"findings": [{"severity": "high|medium|low", "file": "...", "comment": "..."}]}\n'
        "Use APPROVE only when the change fully satisfies the issue with no "
        "significant problems; otherwise REQUEST_CHANGES with concrete, actionable "
        "findings."
    )


REVIEW_JSON_SCHEMA = json.dumps(
    {
        "type": "object",
        "required": ["verdict", "summary", "findings"],
        "properties": {
            "verdict": {"type": "string", "enum": ["APPROVE", "REQUEST_CHANGES"]},
            "summary": {"type": "string"},
            "findings": {
                "type": "array",
                "items": {
                    "type": "object",
                    "required": ["severity", "file", "comment"],
                    "properties": {
                        "severity": {"type": "string", "enum": ["high", "medium", "low"]},
                        "file": {"type": "string"},
                        "comment": {"type": "string"},
                    },
                },
            },
        },
    },
    separators=(",", ":"),
)


def parse_review_json(text: str) -> dict | None:
    """Robustly extract the reviewer's JSON verdict from agy JSON envelopes or raw/fenced JSON."""
    # Strip DeepSeek/reasoning <think>...</think> blocks so braces inside
    # internal reasoning never interfere with JSON extraction.
    stripped = re.sub(r"<think>.*?</think>", "", text, flags=re.DOTALL | re.IGNORECASE).strip()
    # Unwrap `agy --output-format json` envelope if present
    try:
        envelope = json.loads(stripped)
        if isinstance(envelope, dict):
            if isinstance(envelope.get("structured_output"), dict):
                so = envelope["structured_output"]
                if str(so.get("verdict", "")).upper() in ("APPROVE", "REQUEST_CHANGES"):
                    return so
            if str(envelope.get("verdict", "")).upper() in ("APPROVE", "REQUEST_CHANGES"):
                return envelope
            if isinstance(envelope.get("response"), dict):
                resp = envelope["response"]
                if str(resp.get("verdict", "")).upper() in ("APPROVE", "REQUEST_CHANGES"):
                    return resp
            if isinstance(envelope.get("response"), str) and envelope["response"].strip():
                stripped = envelope["response"].strip()
    except ValueError:
        pass

    candidates: list[str] = []
    # Check fenced code blocks from last to first (in case prose includes earlier code snippets)
    for match in reversed(list(re.finditer(r"```(?:json)?\s*(.*?)```", stripped, re.DOTALL))):
        candidates.append(match.group(1).strip())
    candidates.append(stripped)

    decoder = json.JSONDecoder()
    for candidate in candidates:
        # Try scanning every '{' from last to first so earlier braces don't break decoding
        for idx in reversed([m.start() for m in re.finditer(r"\{", candidate)]):
            try:
                data, _ = decoder.raw_decode(candidate, idx)
            except ValueError:
                continue
            if isinstance(data, dict) and str(data.get("verdict", "")).upper() in (
                "APPROVE",
                "REQUEST_CHANGES",
            ):
                return data
    return None


def format_review_findings(verdict: dict) -> str:
    lines: list[str] = []
    for finding in verdict.get("findings") or []:
        if not isinstance(finding, dict):
            continue
        severity = str(finding.get("severity", "unknown")).lower()
        file_ = finding.get("file", "")
        comment = str(finding.get("comment", "")).strip()
        lines.append(f"- **{severity}** `{file_}`: {comment}")
    return "\n".join(lines) or "- (no structured findings provided)"


def run_cloud_pr_review(
    prompt: str, model: str, json_schema: str | None = None
) -> tuple[int, str, bool]:
    """Run an isolated read-only cloud step (PR review or lessons distillation)
    via `agy --mode auto --sandbox --json-schema` on the selected cloud model
    (Gemini pool preferred, Claude fallback).

    Returns (returncode, combined_output, quota_exhausted). On quota errors the
    model's own pool cooldown is recorded so later bursts/reviews on that pool
    pause cleanly without touching the other pool.
    """
    no_tools_prompt = (
        "IMPORTANT: Do NOT call any tools, do NOT read files, and do NOT run commands. "
        "Everything you need is provided in the prompt below. "
        "Return ONLY the required structured JSON verdict immediately.\n\n"
        + prompt
    )
    try:
        res = run(
            [
                AGY_BIN,
                "--mode",
                "auto",
                "--sandbox",
                "--disable-slash-commands",
                "--model",
                model,
                "--output-format",
                "json",
                "--json-schema",
                json_schema or REVIEW_JSON_SCHEMA,
                "-p",
                no_tools_prompt,
            ],
            cwd=REPO_ROOT,
            check=False,
            timeout=WORKER_TIMEOUT_SECONDS,
        )
    except subprocess.TimeoutExpired:
        return 1, f"{model} review timed out after {WORKER_TIMEOUT_SECONDS}s.", False
    combined = f"{res.stdout or ''}\n{res.stderr or ''}".strip()
    if res.returncode != 0:
        if is_quota_error(combined):
            record_pool_cooldown(cloud_pool_for_model(model), combined)
            return res.returncode, combined, True
        return res.returncode, combined, False
    return 0, (res.stdout or "").strip(), False


def run_basalt_pr_review(
    prompt: str, model: str = BASALT_REVIEW_MODEL
) -> tuple[int, str]:
    """Run an isolated, strictly read-only PR review against Basalt's
    OpenAI-compatible `/chat/completions` endpoint, explicitly passing
    `"model": model` (default `"deepseek-review"`)."""
    base_url = os.environ.get("BASALT_OPENAI_BASE_URL", "http://localhost:8080/v1").rstrip("/")
    api_key = os.environ.get("BASALT_API_KEY", "").strip()
    url = f"{base_url}/chat/completions"
    payload = {
        "model": model,
        "temperature": 0.1,
        "max_tokens": BASALT_REVIEW_MAX_TOKENS,
        "messages": [
            {
                "role": "system",
                "content": (
                    "You are an isolated, strictly read-only code reviewer. "
                    "Do NOT assume access to tools or files beyond what is provided. "
                    "Keep your internal reasoning brief and focused — check correctness, "
                    "security, and acceptance criteria only; do not re-derive unchanged code. "
                    "Return ONLY a single valid JSON object matching the verdict schema "
                    '({"verdict": "APPROVE" | "REQUEST_CHANGES", "summary": "...", "findings": [...]}).'
                ),
            },
            {"role": "user", "content": prompt},
        ],
    }
    headers = {"Content-Type": "application/json"}
    if api_key:
        headers["Authorization"] = f"Bearer {api_key}"
    req = urllib.request.Request(
        url,
        data=json.dumps(payload).encode("utf-8"),
        headers=headers,
        method="POST",
    )
    try:
        with urllib.request.urlopen(req, timeout=BASALT_REVIEW_TIMEOUT_SECONDS) as resp:
            raw = resp.read().decode("utf-8", errors="replace")
    except urllib.error.HTTPError as exc:
        body = ""
        try:
            body = exc.read().decode("utf-8", errors="replace")[:500]
        except Exception:
            pass
        return 1, f"Basalt HTTP {exc.code}: {body or exc.reason}"
    except Exception as exc:
        return 1, f"Basalt review request failed ({type(exc).__name__}): {exc}"

    try:
        data = json.loads(raw)
        choices = data.get("choices") or []
        if not choices or not isinstance(choices[0], dict):
            return 1, f"Basalt returned no choices: {raw[:300]}"
        msg = choices[0].get("message") or {}
        content = str(msg.get("content") or "").strip()
        if not content:
            return 1, f"Basalt returned empty message content: {raw[:300]}"
        return 0, content
    except ValueError as exc:
        return 1, f"Basalt returned non-JSON response ({exc}): {raw[:300]}"


def basalt_review_active() -> bool:
    """True when another overlapping tick is currently running a local Basalt
    `deepseek-review` batch (holding a pr-<N>.lock tagged `basalt-review`)."""
    return any(meta.strip() == "basalt-review" for meta in live_pr_locks().values())


def has_pending_qwen4_work(prs: list[dict], review_state: dict) -> tuple[bool, str]:
    """Return (True, reason) when any local `qwen4` work is currently running
    or queued so Basalt stays on `qwen4` and finishes draining the coding queue
    before switching the GPU to `deepseek-review`."""
    active_issues = count_active_issue_locks()
    if active_issues.get("basalt", 0) > 0:
        return True, f"{active_issues['basalt']} active local qwen4 worker(s) running"

    live_pr = live_pr_locks()
    active_pr_fixes = sum(
        1 for meta in live_pr.values() if meta.strip() in ("recovery", "conflict")
    )
    if active_pr_fixes > 0:
        return True, f"{active_pr_fixes} active PR recovery/conflict worker(s) running"

    # Any open PR with a deferred REQUEST_CHANGES fix waiting for qwen4?
    for pr in prs:
        num = pr["number"]
        head = pr.get("headRefOid") or ""
        entry = review_state.get(str(num)) or {}
        if head and head == entry.get("last_reviewed_sha") and entry.get("pending_fix_verdict"):
            return True, f"PR #{num} has a deferred review fix waiting for qwen4"

    # Any open PR needing DIRTY conflict resolution or failed-CI recovery?
    for pr in prs:
        if pr_is_dirty(pr):
            return True, f"PR #{pr['number']} is DIRTY and needs qwen4 conflict resolution"
        if failed_run_ids(pr):
            return True, f"PR #{pr['number']} has failed CI waiting for qwen4 recovery"

    # Any unblocked ready issue waiting for qwen4?
    try:
        ready_issues = fetch_ready_issues()
        if ready_issues:
            if DAG_ENABLED:
                dispatchable, _blocked, _cycles, _meta = resolve_dependency_dag(ready_issues)
                if dispatchable:
                    return True, f"{len(dispatchable)} unblocked ready issue(s) queued for qwen4"
            else:
                return True, f"{len(ready_issues)} ready issue(s) queued for qwen4"
    except Exception:
        pass

    return False, "qwen4 queue is completely empty"


def run_pi_worker(prompt: str, worktree: Path, container_name: str) -> tuple[int, str]:
    """Run the local `pi` (Basalt qwen4) worker inside the sandbox container."""
    try:
        res = run(
            [
                "docker",
                "run",
                "--rm",
                "--name",
                container_name,
                "-e",
                "BASALT_API_KEY",
                "-e",
                "BASALT_OPENAI_BASE_URL",
                "-e",
                "CARGO_TARGET_DIR=/cargo-target",
                "-v",
                "p4hub-cargo-registry:/usr/local/cargo/registry",
                "-v",
                "p4hub-cargo-target:/cargo-target",
                "-v",
                f"{worktree}:/workspace",
                WORKER_IMAGE,
                "--offline",
                "--no-session",
                "--provider",
                "basalt",
                "--model",
                BASALT_MODEL,
                "-p",
                prompt,
            ],
            check=False,
            timeout=WORKER_TIMEOUT_SECONDS,
        )
    except subprocess.TimeoutExpired:
        run(["docker", "rm", "-f", container_name], check=False)
        return 1, f"Worker timed out after {WORKER_TIMEOUT_SECONDS}s."
    if res.returncode != 0:
        return res.returncode, (
            res.stderr or res.stdout or "Worker exited non-zero"
        ).strip()
    return 0, (res.stdout or "").strip()


def build_review_fix_prompt(pr: dict, issue: dict | None, verdict: dict, rounds: int) -> str:
    findings = json.dumps(verdict.get("findings") or [], indent=2)[:8000]
    issue_section = ""
    if issue:
        issue_section = (
            f"## Linked Issue #{issue['number']}: {issue['title']}\n"
            f"{(issue.get('body') or '').strip()[:8000]}\n\n"
        )
    return (
        "You are addressing adversarial review feedback on an existing factory PR "
        f"in {REPO}.\n"
        "Follow AGENTS.md strictly. Only edit files inside the current repository directory.\n"
        "Do NOT run git commit or git push — the host orchestrator handles git & PR updates.\n\n"
        f"## PR: {pr['title']}\n"
        f"Branch: {pr.get('headRefName', '')}\n\n"
        f"{issue_section}"
        f"## Reviewer Summary\n{str(verdict.get('summary', '')).strip()[:3000]}\n\n"
        f"## Review Findings (round {rounds}/{MAX_REVIEW_ROUNDS})\n"
        "Address EVERY finding below (high severity first), keeping the change "
        "minimal and focused.\n"
        f"```json\n{findings}\n```"
        f"{lessons_prompt_block()}\n"
        "All existing tests must keep passing (the full verification gate runs next).\n"
        "Summarize what you changed and how each finding was addressed."
    )


def apply_review_fixes(pr: dict, issue: dict | None, verdict: dict, rounds: int) -> str:
    """Check out the PR branch in a temp sibling worktree, run the local worker
    on the review findings, re-run the verification gate, and push the fix.

    Returns a 3-way status so callers can distinguish a deferred skip from a
    completed fix round:
    - "applied": fixes were committed and pushed to the PR branch.
    - "skipped": Basalt was offline and the cloud fallback was unavailable
      (disabled, both quota pools below floor/cooldown, or quota hit); the PR
      was left untouched and should retry cleanly on a later tick.
    - "failed": a worker, verification gate, or push error occurred.
    """
    num = pr["number"]
    branch = pr.get("headRefName", "")

    # Basalt health gate: checked up front (before any network git fetch or
    # worktree churn) so a deferred tick does no work at all. When the local
    # inference server is offline, fall back to a cloud burst for fix commits
    # (Gemini pool preferred, Claude pool fallback; if enabled and either
    # quota is available); otherwise skip cleanly.
    use_cloud_model: str | None = None
    basalt_ok, basalt_msg = check_basalt_available()
    if not basalt_ok:
        burst_ok, burst_msg = burst_fallback_enabled()
        if not burst_ok:
            log(
                f"[PR #{num}] Basalt unavailable ({basalt_msg}); skipping review fixes "
                f"({burst_msg}) until Basalt is back online."
            )
            return "skipped"
        burst_model, quota_msg = select_cloud_model("burst")
        if burst_model is None:
            log(
                f"[PR #{num}] Basalt unavailable ({basalt_msg}) and cloud burst "
                f"unavailable ({quota_msg}); skipping review fixes until Basalt "
                "or quota is available."
            )
            return "skipped"
        use_cloud_model = burst_model
        log(
            f"[PR #{num}] Basalt unavailable ({basalt_msg}); falling back to cloud "
            f"burst for review fixes — {quota_msg}."
        )

    worktree = WORKTREES_DIR / f"pr-review-{num}"
    WORKTREES_DIR.mkdir(parents=True, exist_ok=True)
    try:
        run(["git", "fetch", "origin", branch], cwd=REPO_ROOT)
        if worktree.exists():
            run(["git", "worktree", "remove", "--force", str(worktree)], cwd=REPO_ROOT, check=False)
        run(
            ["git", "worktree", "add", "--detach", str(worktree), f"origin/{branch}"],
            cwd=REPO_ROOT,
        )

        prompt = build_review_fix_prompt(pr, issue, verdict, rounds)

        if use_cloud_model:
            ok, output, quota_hit = run_cloud_burst(
                {"number": num}, worktree, prompt, use_cloud_model
            )
            if quota_hit:
                log(
                    f"[PR #{num}] Cloud quota hit during review fixes; cooldown recorded. "
                    "Will retry once quota replenishes."
                )
                return "skipped"
            if not ok:
                log(f"[PR #{num}] Cloud burst review-fix error: {output[:300]}")
                return "failed"
        else:
            log(f"[PR #{num}] Running local pi worker ({BASALT_MODEL}) on review findings...")
            # Gate behind the shared Basalt concurrency cap so review fixes
            # running in parallel with issue dispatch respect BASALT_MAX_CONCURRENCY.
            with BASALT_WORKER_SEMAPHORE:
                rc, output = run_pi_worker(
                    prompt, worktree, f"p4hub-worker-pr-{num}-review{rounds}"
                )
            if rc != 0:
                log(f"[PR #{num}] Review-fix worker error: {output[:300]}")
                return "failed"

        ok, gate_msg = run_verification_gate(worktree)
        if not ok:
            log(f"[PR #{num}] Verification gate failed on review fixes: {gate_msg[:300]}")
            return "failed"

        diff = run(["git", "status", "--porcelain"], cwd=worktree).stdout.strip()
        if not diff:
            log(f"[PR #{num}] Review-fix worker produced no changes.")
            return "failed"

        run(["git", "add", "-A"], cwd=worktree)
        run(["git", "commit", "-m", f"fix: address review feedback for {branch}"], cwd=worktree)
        push_res = run(["git", "push", "origin", f"HEAD:{branch}"], cwd=worktree, check=False)
        if push_res.returncode != 0:
            detail = (push_res.stderr or push_res.stdout or "git push failed").strip()
            log(f"[PR #{num}] {detail[:300]}")
            return "failed"
        log(
            f"[PR #{num}] Pushed review fixes to {branch}; "
            "CI and a fresh Neon review will re-run on the new SHA."
        )
        return "applied"
    finally:
        if worktree.exists():
            run(["git", "worktree", "remove", "--force", str(worktree)], cwd=REPO_ROOT, check=False)


def apply_cloud_review_escalation(
    pr: dict, issue: dict | None, verdict: dict, rounds: int, escalate_model: str
) -> str:
    """One final review-fix round on the cloud after local qwen4 exhausted
    FACTORY_MAX_REVIEW_ROUNDS. Runs `agy --mode auto --sandbox --model
    <escalate_model>` (Gemini escalation model or its Claude fallback, as
    selected by select_cloud_model("escalate")) directly in the PR worktree,
    verifies via run_verification_gate(), and pushes the fix. Caller decides
    whether to fall back to needs-human based on the returned status.

    Git/worktree failures (CalledProcessError) are contained here and return
    "failed" so the caller can fall back to needs-human instead of crashing
    the concurrent review batch.

    Returns "applied" when fixes were pushed, otherwise "failed".
    """
    num = pr["number"]
    branch = pr.get("headRefName", "")

    worktree = WORKTREES_DIR / f"pr-review-{num}"
    WORKTREES_DIR.mkdir(parents=True, exist_ok=True)
    try:
        run(["git", "fetch", "origin", branch], cwd=REPO_ROOT)
        if worktree.exists():
            run(["git", "worktree", "remove", "--force", str(worktree)], cwd=REPO_ROOT, check=False)
        run(
            ["git", "worktree", "add", "--detach", str(worktree), f"origin/{branch}"],
            cwd=REPO_ROOT,
        )
        # Remember the base commit: `agy --mode auto` may legitimately commit
        # its verified fix locally inside the sandboxed worktree (network push
        # blocked by --sandbox), so a clean working tree alone does NOT mean
        # no changes were produced.
        base_sha = run(["git", "rev-parse", "HEAD"], cwd=worktree).stdout.strip()

        prompt = build_review_fix_prompt(pr, issue, verdict, rounds)
        log(
            f"[PR #{num}] Final cloud escalation fix round with "
            f"{escalate_model} (agy) on {branch}..."
        )
        try:
            res = run(
                [
                    AGY_BIN,
                    "--mode",
                    "auto",
                    "--sandbox",
                    "--model",
                    escalate_model,
                    "-p",
                    prompt,
                ],
                cwd=worktree,
                check=False,
                timeout=WORKER_TIMEOUT_SECONDS,
            )
        except subprocess.TimeoutExpired:
            log(
                f"[PR #{num}] Cloud escalation fix timed out after "
                f"{WORKER_TIMEOUT_SECONDS}s."
            )
            return "failed"
        output = f"{res.stdout or ''}\n{res.stderr or ''}".strip()
        if res.returncode != 0:
            if is_quota_error(output):
                record_pool_cooldown(cloud_pool_for_model(escalate_model), output)
            log(f"[PR #{num}] Cloud escalation fix error: {output[:300]}")
            return "failed"

        # Check for actual changes BEFORE spending a full verification cycle:
        # either a working-tree diff exists, or `agy --mode auto` already
        # committed its verified fix locally inside the sandboxed worktree.
        diff = run(["git", "status", "--porcelain"], cwd=worktree).stdout.strip()
        head_sha = run(["git", "rev-parse", "HEAD"], cwd=worktree).stdout.strip()
        if not diff and (not head_sha or head_sha == base_sha):
            log(f"[PR #{num}] Cloud escalation produced no changes.")
            return "failed"

        ok, gate_msg = run_verification_gate(worktree)
        if not ok:
            log(f"[PR #{num}] Verification gate failed on cloud escalation fixes: {gate_msg[:300]}")
            return "failed"

        if diff:
            run(["git", "add", "-A"], cwd=worktree)
            run(
                ["git", "commit", "-m", f"fix: final cloud escalation round for {branch}"],
                cwd=worktree,
            )
        else:
            # Working tree is clean: the fix is only usable if `agy` already
            # committed it locally inside the worktree.
            log(
                f"[PR #{num}] Cloud escalation already committed locally "
                f"({head_sha[:12]}); pushing the existing commit instead of "
                "discarding it."
            )

        push_res = run(["git", "push", "origin", f"HEAD:{branch}"], cwd=worktree, check=False)
        if push_res.returncode != 0:
            detail = (push_res.stderr or push_res.stdout or "git push failed").strip()
            log(f"[PR #{num}] {detail[:300]}")
            return "failed"
        log(
            f"[PR #{num}] Pushed cloud escalation fixes ({escalate_model}) to {branch}; "
            "CI and a fresh review will re-run on the new SHA."
        )
        return "applied"
    except subprocess.CalledProcessError as exc:
        detail = ((exc.stderr or exc.stdout) or "").strip() or str(exc)
        log(f"[PR #{num}] Cloud escalation git error: {detail[:300]}")
        return "failed"
    finally:
        if worktree.exists():
            run(["git", "worktree", "remove", "--force", str(worktree)], cwd=REPO_ROOT, check=False)


def reviewer_description(model: str) -> str:
    """Human-readable reviewer label for PR comments, naming the fallback
    model & pool when the Gemini reviewer was replaced by Claude or Basalt."""
    if model == BASALT_REVIEW_MODEL:
        return f"Basalt local reviewer (`{model}`)"
    if model == REVIEW_MODEL:
        return f"Gemini Neon (`{model}`)"
    pool_label = QUOTA_POOLS[cloud_pool_for_model(model)]["label"]
    return f"cloud fallback reviewer (`{model}`, {pool_label} pool)"


# ---------------------------------------------------------------------------
# Closed-loop review distiller -> budgeted docs/LESSONS_LEARNED.md
# ---------------------------------------------------------------------------

LESSONS_JSON_SCHEMA = json.dumps(
    {
        "type": "object",
        "required": ["should_update", "summary", "updated_markdown"],
        "properties": {
            "should_update": {"type": "boolean"},
            "summary": {"type": "string"},
            "updated_markdown": {"type": "string"},
        },
    },
    separators=(",", ":"),
)


def enforce_lessons_budget(markdown: str, max_lines: int | None = None) -> str:
    """Compact distilled lessons so docs/LESSONS_LEARNED.md stays strictly
    within the line budget (LESSONS_MAX_LINES, default 80): trailing blank
    lines are stripped and any overflow is hard-truncated. The committed file
    is additionally enforced by the hygiene unit test in
    scripts/test_factory.py, and callers must verify with
    missing_lessons_sections() that truncation did not drop required sections."""
    limit = LESSONS_MAX_LINES if max_lines is None else max_lines
    lines = markdown.rstrip().splitlines()
    if len(lines) > limit:
        lines = lines[:limit]
    return "\n".join(lines) + ("\n" if lines else "")


def missing_lessons_sections(markdown: str) -> list[str]:
    """Required LESSONS section headings absent from `markdown` (e.g. because
    enforce_lessons_budget truncated the file mid-section)."""
    return [s for s in REQUIRED_LESSONS_SECTIONS if s not in markdown]


def read_current_lessons() -> str | None:
    """Return the docs/LESSONS_LEARNED.md content the Distiller must prompt
    against, or None when unreadable.

    For the default repo lessons file, prefer a freshly fetched
    `origin/main:docs/LESSONS_LEARNED.md` over the local REPO_ROOT working
    tree: a stale local checkout (behind origin/main after an earlier lessons
    PR merged) would otherwise prompt from outdated content and silently
    revert recently merged lessons when the distilled file is committed on a
    branch off origin/main. Falls back to the local copy when git/origin is
    unavailable or the file does not exist on origin/main. A non-default
    FACTORY_LESSONS_FILE is always read directly."""
    default_path = REPO_ROOT / "docs" / "LESSONS_LEARNED.md"
    if LESSONS_FILE == default_path:
        try:
            run(["git", "fetch", "origin", "main"], cwd=REPO_ROOT, check=False)
            res = run(
                ["git", "show", "origin/main:docs/LESSONS_LEARNED.md"],
                cwd=REPO_ROOT,
                check=False,
            )
            if res.returncode == 0 and res.stdout.strip():
                return res.stdout
        except OSError:
            pass
    try:
        return LESSONS_FILE.read_text()
    except OSError:
        return None


def accumulate_review_findings(previous: str, new: str, cap: int = FINDINGS_HISTORY_CAP) -> str:
    """Accumulate a PR's REQUEST_CHANGES findings across review rounds so the
    closed-loop Distiller sees every round's findings (round 1 may have caught
    the recurring architectural pitfall even when a later round only caught a
    minor nit). Newest round is appended last; when the total exceeds `cap`
    characters the overflow is trimmed from the end, preserving the earliest
    rounds within the cap."""
    combined = f"{previous}\n\n{new}" if previous.strip() else new
    if len(combined) > cap:
        combined = combined[:cap]
    return combined


def parse_distill_json(text: str) -> dict | None:
    """Robustly extract the Distiller's {should_update, summary,
    updated_markdown} JSON from agy JSON envelopes or raw/fenced JSON."""
    stripped = text.strip()
    try:
        envelope = json.loads(stripped)
        if isinstance(envelope, dict):
            if (
                isinstance(envelope.get("structured_output"), dict)
                and isinstance(envelope["structured_output"].get("should_update"), bool)
            ):
                return envelope["structured_output"]
            if isinstance(envelope.get("should_update"), bool):
                return envelope
            if (
                isinstance(envelope.get("response"), dict)
                and isinstance(envelope["response"].get("should_update"), bool)
            ):
                return envelope["response"]
            if isinstance(envelope.get("response"), str) and envelope["response"].strip():
                stripped = envelope["response"].strip()
    except ValueError:
        pass

    candidates: list[str] = []
    for match in reversed(list(re.finditer(r"```(?:json)?\s*(.*?)```", stripped, re.DOTALL))):
        candidates.append(match.group(1).strip())
    candidates.append(stripped)

    decoder = json.JSONDecoder()
    for candidate in candidates:
        for idx in reversed([m.start() for m in re.finditer(r"\{", candidate)]):
            try:
                data, _ = decoder.raw_decode(candidate, idx)
            except ValueError:
                continue
            if isinstance(data, dict) and isinstance(data.get("should_update"), bool):
                return data
    return None


def build_distill_prompt(pr: dict, findings: str, current_markdown: str) -> str:
    """Build the closed-loop Distiller prompt: the PR's REQUEST_CHANGES review
    findings + the current docs/LESSONS_LEARNED.md, asking for a strict
    {should_update, summary, updated_markdown} JSON verdict."""
    return (
        "You are the p4hub software factory Lessons Distiller. A factory PR that "
        "previously received REQUEST_CHANGES reviews has now been APPROVED. "
        "Decide whether its review findings contain a RECURRING, GENERALIZABLE "
        "lesson that future workers must not repeat, and fold it into "
        "docs/LESSONS_LEARNED.md.\n\n"
        "Rules:\n"
        "- Return should_update=false for one-off typos, PR-specific bugs, or "
        "lessons already covered by the current file.\n"
        "- When should_update=true, return the COMPLETE updated "
        "docs/LESSONS_LEARNED.md: deduplicated, compact, and STRICTLY <= "
        f"{LESSONS_MAX_LINES} lines — merge or drop weaker entries rather than "
        "growing the file.\n"
        "- updated_markdown must be the full file content, never a diff or an "
        "excerpt.\n\n"
        f"## PR #{pr['number']}: {pr.get('title', '')}\n\n"
        f"## Review Findings That Led To Changes\n{findings[:8000]}\n\n"
        f"## Current docs/LESSONS_LEARNED.md\n{current_markdown}\n\n"
        "Respond with ONLY a strict JSON object (no prose) in exactly this shape:\n"
        '{"should_update": bool, "summary": str, "updated_markdown": str}'
    )


def run_cloud_distill(prompt: str, model: str) -> tuple[int, str, bool]:
    """Run the read-only Distiller via `agy` on the selected cloud model with
    the lessons JSON schema (shares run_cloud_pr_review's quota handling)."""
    return run_cloud_pr_review(prompt, model, json_schema=LESSONS_JSON_SCHEMA)


def distill_lessons_from_pr(pr: dict, head_sha: str = "") -> bool:
    """Closed-loop review distiller for one APPROVED factory PR that previously
    received REQUEST_CHANGES.

    Inspects the PR's recorded review findings + the current
    docs/LESSONS_LEARNED.md via an escalate-role cloud model. Returns True only
    when a distilled update was committed on a `factory/lessons-pr-<N>` branch
    and its docs PR opened; returns False (a clean no-op) for one-off typos,
    PR-specific bugs, already-covered rules, quota/model/git/gh failures —
    distillation must NEVER fail or block the original feature PR.
    """
    num = pr["number"]
    current = read_current_lessons()
    if current is None:
        log(f"[PR #{num}] Distiller: {LESSONS_FILE} unreadable; skipping.")
        return False
    entry = load_pr_review_state().get(str(num)) or {}
    findings = str(entry.get("last_findings") or "").strip() or "(no structured findings recorded)"

    model, model_msg = select_cloud_model("escalate")
    if model is None:
        log(f"[PR #{num}] Distiller skipped — no cloud model available ({model_msg}).")
        return False

    log(f"[PR #{num}] Distilling review lessons via {model} ({model_msg})...")
    rc, output, quota_hit = run_cloud_distill(
        build_distill_prompt(pr, findings, current), model
    )
    if quota_hit:
        log(
            f"[PR #{num}] Distiller: cloud quota hit ({QUOTA_POOLS[cloud_pool_for_model(model)]['label']} "
            "pool); cooldown recorded. Feature PR is unaffected."
        )
        return False
    if rc != 0:
        log(f"[PR #{num}] Distiller failed: {output[:300]}")
        return False
    result = parse_distill_json(output)
    if result is None:
        log(f"[PR #{num}] Distiller: could not parse JSON verdict; skipping.")
        return False
    summary = str(result.get("summary") or "").strip()
    if not bool(result.get("should_update")):
        log(f"[PR #{num}] Distiller: no generalizable lesson to record ({summary[:200]}).")
        return False
    updated = enforce_lessons_budget(str(result.get("updated_markdown") or ""))
    if not updated.strip():
        log(f"[PR #{num}] Distiller: empty updated lessons; skipping.")
        return False
    missing = missing_lessons_sections(updated)
    if missing:
        # Hard budget truncation may have cut required sections (or bullets)
        # mid-sentence; committing that would break the hygiene CI test, so
        # reject the output instead of opening a lessons PR we know will fail.
        log(
            f"[PR #{num}] Distiller: updated lessons dropped required section(s) "
            f"{missing} after budget truncation; skipping lessons PR."
        )
        return False
    if updated.strip() == current.strip():
        log(f"[PR #{num}] Distiller: updated lessons identical to current file; skipping.")
        return False
    opened = _open_lessons_pr(pr, num, updated, summary)
    if opened and head_sha:
        update_pr_review_state(
            lambda s, k=str(num), h=head_sha: s.setdefault(k, {}).update(
                {"distilled_sha": h}
            )
        )
    return opened


def _open_lessons_pr(pr: dict, num: int, updated_markdown: str, summary: str) -> bool:
    """Commit the distilled lessons on a `factory/lessons-pr-<N>` branch and
    open a small `docs: distill lessons from PR #<N>` PR — which goes through
    normal CI + review + auto-merge like every other factory PR. Any git/gh
    error propagates to distill_lessons_from_pr()'s caller, which contains it
    (the feature PR is already approved/auto-merge-armed by then)."""
    branch = f"factory/lessons-pr-{num}"
    worktree = WORKTREES_DIR / f"lessons-pr-{num}"
    commit_msg = f"docs: distill lessons from PR #{num}"
    WORKTREES_DIR.mkdir(parents=True, exist_ok=True)
    try:
        run(["git", "fetch", "origin", "main"], cwd=REPO_ROOT)
        if worktree.exists():
            run(["git", "worktree", "remove", "--force", str(worktree)], cwd=REPO_ROOT, check=False)
        run(["git", "branch", "-D", branch], cwd=REPO_ROOT, check=False)
        run(
            ["git", "worktree", "add", "-b", branch, str(worktree), "origin/main"],
            cwd=REPO_ROOT,
        )
        target = worktree / "docs" / "LESSONS_LEARNED.md"
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(updated_markdown)
        if not run(["git", "status", "--porcelain"], cwd=worktree).stdout.strip():
            log(f"[PR #{num}] Distiller: lessons PR would be empty; skipping.")
            return False
        run(["git", "add", "-A"], cwd=worktree)
        run(["git", "commit", "-m", commit_msg], cwd=worktree)
        run(["git", "push", "-u", "origin", branch], cwd=worktree)
        body = (
            f"Automated lessons distillation from factory PR #{num} "
            f"(`REQUEST_CHANGES -> APPROVED` review loop).\n\n"
            f"{summary[:2000] or '(no summary returned)'}\n"
        )
        pr_res = run(
            [
                "gh",
                "pr",
                "create",
                "--repo",
                REPO,
                "--head",
                branch,
                "--base",
                "main",
                "--title",
                commit_msg,
                "--body",
                body,
            ],
            cwd=worktree,
        )
        url = (pr_res.stdout or "").strip()
        log(f"[PR #{num}] Opened lessons PR: {url}")
        if AUTO_MERGE and REVIEW_ENABLED and url:
            # Match normal factory PRs: while the isolated review loop is
            # enabled, auto-merge is deferred until the reviewer approves —
            # LLM-edited lessons injected into every worker prompt must pass
            # the same review gate, never auto-merge on green CI alone.
            log(
                f"[PR #{num}] Review loop enabled; auto-merge deferred until the "
                "isolated cloud reviewer approves the lessons PR."
            )
        elif AUTO_MERGE and url:
            arm_auto_merge(
                url,
                label=f"PR #{num} lessons",
                auto_ok_msg="Armed GitHub auto-merge (squash) on the lessons PR.",
                fail_prefix="Could not arm auto-merge on the lessons PR",
            )
        return True
    finally:
        if worktree.exists():
            run(["git", "worktree", "remove", "--force", str(worktree)], cwd=REPO_ROOT, check=False)


def review_single_pr(
    pr: dict, review_model: str, *, use_basalt: bool = False
) -> bool:
    """Review one open factory PR, guarded by its per-PR lock (pr-<N>.lock,
    tagged "review" for cloud reviews or "basalt-review" for local Basalt
    reviews so overlapping ticks never start qwen4 workers mid-batch)."""
    num = pr["number"]
    lock_tag = "basalt-review" if use_basalt else "review"
    with stage_lock(f"pr-{num}.lock", metadata=lock_tag) as acquired:
        if not acquired:
            log(
                f"[PR #{num}] Review/fix loop already running in another "
                "factory tick (PR lock held); skipping this tick."
            )
            return True
        return _review_single_pr_locked(pr, review_model, use_basalt=use_basalt)


def _review_single_pr_locked(
    pr: dict, review_model: str, *, use_basalt: bool = False
) -> bool:
    """Review one open factory PR with the isolated reviewer (cloud Gemini /
    Claude preferred, or local Basalt `deepseek-review` when cloud quota is
    depleted) and act on the verdict."""
    num = pr["number"]
    head = pr.get("headRefOid") or "unknown"
    url = pr.get("url", "")
    key = str(num)
    # A fresh review run (new head SHA) supersedes any deferred fix verdict.
    update_pr_review_state(
        lambda s, k=key: s.get(k, {}).pop("pending_fix_verdict", None)
    )
    log(f"[PR #{num}] Reviewing head {head[:12]} with isolated {review_model} reviewer...")

    issue = fetch_linked_issue(pr)
    if issue is None and is_lessons_pr(pr):
        # Distiller lessons PRs have no linked issue: review them directly
        # against the distillation PR description (AGENTS.md + diff still
        # apply), so `factory/lessons-pr-<N>` branches get the same isolated
        # review loop as feature PRs before auto-merge.
        issue = {"number": num, "title": pr.get("title", ""), "body": pr.get("body", "")}
    if issue is None:
        log(
            f"[PR #{num}] Linked issue missing or not authored by an allowlisted "
            "maintainer; skipping review."
        )
        return True

    prompt = build_review_prompt(pr, issue, fetch_pr_diff(num))
    if use_basalt:
        with BASALT_WORKER_SEMAPHORE:
            rc, output = run_basalt_pr_review(prompt, review_model)
        quota_hit = False
    else:
        rc, output, quota_hit = run_cloud_pr_review(prompt, review_model)
    if quota_hit:
        log(
            f"[PR #{num}] {QUOTA_POOLS[cloud_pool_for_model(review_model)]['label']} "
            "quota hit during review; cooldown recorded. Leaving PR open without "
            "needs-human; will retry once quota replenishes."
        )
        return True
    if rc != 0:
        log(f"[PR #{num}] Reviewer failed: {output[:300]}")
        return False

    verdict = parse_review_json(output)
    if verdict is None:
        log(f"[PR #{num}] Could not parse reviewer JSON verdict; skipping this round.")
        return False

    decision = str(verdict.get("verdict", "")).upper()
    summary = str(verdict.get("summary", "")).strip()

    if decision == "APPROVE":
        update_pr_review_state(
            lambda s, k=key, h=head: s.setdefault(k, {}).update(
                {"approved_sha": h, "last_reviewed_sha": h}
            )
        )
        run(
            [
                "gh",
                "pr",
                "comment",
                str(num),
                "--repo",
                REPO,
                "--body",
                f"Reviewed & approved by {reviewer_description(review_model)}.\n\n"
                f"{summary[:2000] or '(no summary returned)'}",
            ],
            check=False,
        )
        log(f"[PR #{num}] APPROVED by {review_model}.")
        if AUTO_MERGE:
            arm_auto_merge(
                url,
                label=f"PR #{num}",
                auto_ok_msg="Armed GitHub auto-merge (squash) after review approval.",
                fail_prefix="Could not arm auto-merge",
            )
        # Closed-loop distiller: fold this PR's REQUEST_CHANGES findings into
        # docs/LESSONS_LEARNED.md. Runs strictly AFTER auto-merge is armed and
        # swallows every failure, so distillation can never fail or block the
        # approved feature PR (issue #105).
        if DISTILL_LESSONS_ENABLED and not is_lessons_pr(pr):
            # A lessons PR distilling itself would be self-referential; only
            # feature PRs feed the closed loop.
            prior = load_pr_review_state().get(key) or {}
            if int(prior.get("rounds", 0)) > 0 and prior.get("distilled_sha") != head:
                try:
                    distill_lessons_from_pr(pr, head)
                except Exception as exc:
                    log(
                        f"[PR #{num}] Lesson distillation failed "
                        f"({type(exc).__name__}: {exc}); feature PR unaffected."
                    )
        return True

    if decision != "REQUEST_CHANGES":
        log(f"[PR #{num}] Unknown reviewer verdict '{decision}'; skipping.")
        return False

    rounds_box: list[int] = []
    findings_text = format_review_findings(verdict)[:4000]

    def _bump_rounds(s: dict, k: str = key, h: str = head) -> None:
        entry = s.setdefault(k, {})
        rounds_box.append(int(entry.get("rounds", 0)) + 1)
        entry["rounds"] = rounds_box[-1]
        entry["last_reviewed_sha"] = h
        # Persist the findings for the closed-loop Distiller: when this PR is
        # later APPROVED, its findings are distilled into
        # docs/LESSONS_LEARNED.md by distill_lessons_from_pr(). Accumulate
        # across rounds (bounded by FINDINGS_HISTORY_CAP) so an early round's
        # recurring architectural finding is never overwritten by a later
        # round's minor nit.
        entry["last_findings"] = accumulate_review_findings(
            str(entry.get("last_findings") or ""), findings_text
        )

    update_pr_review_state(_bump_rounds)
    rounds = rounds_box[-1] if rounds_box else 1

    run(
        [
            "gh",
            "pr",
            "comment",
            str(num),
            "--repo",
            REPO,
            "--body",
            f"Isolated {reviewer_description(review_model)} review requested changes "
            f"(round {rounds}).\n\n"
            f"{summary[:2000]}\n\n### Findings\n{format_review_findings(verdict)[:4000]}",
        ],
        check=False,
    )

    if rounds > MAX_REVIEW_ROUNDS:
        # Final cloud escalation: local qwen4 has completed
        # MAX_REVIEW_ROUNDS fix rounds without approval. Before handing off to
        # a human, give one last fix round to a stronger cloud model (once per
        # PR, only when a cloud quota pool is available).
        already_escalated = bool(
            (load_pr_review_state().get(key) or {}).get("cloud_escalated")
        )
        if REVIEW_ESCALATE_ENABLED and not already_escalated:
            esc_model, esc_msg = select_cloud_model("escalate")
            if esc_model:
                update_pr_review_state(
                    lambda s, k=key: s.setdefault(k, {}).update(
                        {"cloud_escalated": True}
                    )
                )
                log(
                    f"[PR #{num}] Local review rounds exhausted; escalating one final "
                    f"fix round to cloud before needs-human — {esc_msg}."
                )
                esc_status = apply_cloud_review_escalation(
                    pr, issue, verdict, rounds, esc_model
                )
                if esc_status == "applied":
                    return True
                log(
                    f"[PR #{num}] Cloud escalation round {esc_status}; "
                    "falling back to needs-human."
                )
            else:
                log(
                    f"[PR #{num}] Cloud escalation unavailable ({esc_msg}); "
                    "handing off to a human."
                )
        run(
            [
                "gh",
                "pr",
                "comment",
                str(num),
                "--repo",
                REPO,
                "--body",
                f"Reached the maximum of {MAX_REVIEW_ROUNDS} review round(s) "
                "(FACTORY_MAX_REVIEW_ROUNDS) without approval; handing off to a human maintainer.",
            ],
            check=False,
        )
        issue_num = linked_issue_number(pr)
        if issue_num:
            set_labels(issue_num, add=["needs-human"])
            log(f"[PR #{num}] Linked issue #{issue_num} labeled needs-human.")
        log(f"[PR #{num}] Stopped after {rounds} review round(s).")
        return False

    if use_basalt:
        # Single-model GPU batching: do NOT immediately spawn a qwen4 fix
        # worker while Basalt has deepseek-review loaded. Persist the verdict
        # so the entire deepseek-review batch completes first, then qwen4
        # drains all accumulated REQUEST_CHANGES fixes together on the next
        # qwen4 phase.
        update_pr_review_state(
            lambda s, k=key, v=verdict: s.setdefault(k, {}).update(
                {"pending_fix_verdict": v}
            )
        )
        log(
            f"[PR #{num}] REQUEST_CHANGES (round {rounds}/{MAX_REVIEW_ROUNDS}) from "
            f"{review_model}; deferring {BASALT_MODEL} fix until the {review_model} "
            "review batch finishes."
        )
        return True

    log(f"[PR #{num}] REQUEST_CHANGES (round {rounds}/{MAX_REVIEW_ROUNDS}); dispatching fix worker.")
    fix_status = apply_review_fixes(pr, issue, verdict, rounds)
    if fix_status == "applied":
        return True
    if fix_status == "skipped":
        # The Neon review already ran and posted its verdict for this head
        # SHA, so keep last_reviewed_sha/rounds as-is (rolling them back
        # would re-trigger a full Neon review — and duplicate reviews — on
        # every tick while Basalt is offline). Persist the deferred verdict
        # so a later tick can retry apply_review_fixes() directly without
        # re-running the reviewer.
        update_pr_review_state(
            lambda s, k=key, v=verdict: s.setdefault(k, {}).update(
                {"pending_fix_verdict": v}
            )
        )
        log(
            f"[PR #{num}] Review fix deferred; verdict saved for a direct fix-only "
            "retry on a later tick (no re-review of this SHA)."
        )
        return False
    return False


def retry_deferred_review_fix(pr: dict) -> bool:
    """Retry a review fix that was deferred on an earlier tick (Basalt offline
    and cloud fallback unavailable) using the verdict persisted in the review
    state file, guarded by the same per-PR lock as the review loop."""
    num = pr["number"]
    with stage_lock(f"pr-{num}.lock", metadata="review") as acquired:
        if not acquired:
            log(
                f"[PR #{num}] Review/fix loop already running in another "
                "factory tick (PR lock held); deferring the fix retry."
            )
            return True
        return _retry_deferred_review_fix_locked(pr)


def _retry_deferred_review_fix_locked(pr: dict) -> bool:
    """Retry a review fix that was deferred on an earlier tick (Basalt offline
    and cloud fallback unavailable) using the verdict persisted in the review
    state file. The Neon review for this head SHA already ran and posted its
    verdict, so we must NOT re-run the reviewer here - only the fix worker."""
    num = pr["number"]
    key = str(num)
    entry = load_pr_review_state().get(key) or {}
    verdict = entry.get("pending_fix_verdict") or {}
    rounds = int(entry.get("rounds", 1))
    issue = fetch_linked_issue(pr)
    log(
        f"[PR #{num}] Retrying deferred review fix (round {rounds}/{MAX_REVIEW_ROUNDS}) "
        "with saved verdict; no re-review of this SHA."
    )
    fix_status = apply_review_fixes(pr, issue, verdict, rounds)
    if fix_status == "applied":
        update_pr_review_state(
            lambda s, k=key: s.get(k, {}).pop("pending_fix_verdict", None)
        )
        log(f"[PR #{num}] Deferred review fix applied on retry.")
        return True
    if fix_status == "failed":
        update_pr_review_state(
            lambda s, k=key: s.get(k, {}).pop("pending_fix_verdict", None)
        )
        return False
    # Still "skipped": Basalt/quota unavailable; keep the verdict and retry
    # cleanly on a later tick.
    return True


def review_open_prs() -> bool:
    """Isolated adversarial PR review loop: an isolated cloud reviewer
    (Gemini Neon (XHigh) preferred, Claude Opus fallback when the Gemini
    quota pool is exhausted) must approve a green factory PR before GitHub
    auto-merge is armed; REQUEST_CHANGES loops back to the local worker
    (capped) until approved or escalated.
    """
    if not REVIEW_ENABLED:
        log("PR review: disabled (FACTORY_REVIEW_ENABLED=false); skipping.")
        return True

    try:
        prs = fetch_open_factory_prs()
    except subprocess.CalledProcessError as exc:
        log(f"PR review: could not list PRs: {(exc.stderr or exc.stdout or '').strip()[:200]}")
        return False

    state = load_pr_review_state()
    candidates: list[dict] = []
    deferred: list[tuple[dict, dict]] = []
    for pr in prs:
        num = pr["number"]
        head = pr.get("headRefOid") or ""
        if not pr_ci_all_success(pr):
            log(f"[PR #{num}] CI not fully green yet; skipping review.")
            continue
        entry = state.get(str(num)) or {}
        if head and head == entry.get("last_reviewed_sha"):
            if entry.get("pending_fix_verdict"):
                # Head SHA unchanged since the (already-posted) review verdict:
                # retry only the deferred fix, never re-run the Neon reviewer.
                deferred.append((pr, entry))
            else:
                log(f"[PR #{num}] Head {head[:12]} already reviewed; skipping.")
            continue
        candidates.append(pr)

    all_ok = True
    if deferred and basalt_review_active():
        log(
            f"PR review: skipping {len(deferred)} deferred {BASALT_MODEL} fix(es) "
            f"while {BASALT_REVIEW_MODEL} batch is active on Basalt."
        )
    else:
        for pr, _entry in deferred:
            if not retry_deferred_review_fix(pr):
                all_ok = False

    if not candidates:
        if deferred:
            return all_ok
        log(f"PR review: no open factory PR(s) awaiting review ({len(prs)} total).")
        return True

    # Probe the pr-<N>.lock flocks live across all overlapping ticks ONCE
    # and use the same snapshot for both safety checks below.
    live_pr = live_pr_locks()

    # Skip PRs already locked by another overlapping tick (in-flight review
    # or CI recovery that has not yet recorded last_reviewed_sha) BEFORE
    # applying the review_slots cap: slicing locked PRs into the cap would
    # make review_single_pr() skip them on the held lock and starve unlocked
    # newly opened PRs even when review slots are actually free.
    held = [pr for pr in candidates if pr["number"] in live_pr]
    for pr in held:
        log(
            f"[PR #{pr['number']}] Review/fix loop already running in another "
            "factory tick (PR lock held); skipping this tick."
        )
    if held:
        candidates = [pr for pr in candidates if pr["number"] not in live_pr]
        if not candidates:
            return all_ok

    # Cross-tick review concurrency cap: derive the in-flight review count
    # from the same live pr-lock snapshot (only review-tagged locks consume a
    # slot), so the TOTAL in-flight Neon reviews never exceed
    # FACTORY_REVIEW_CONCURRENCY (a tick reviewing 3 PRs must not let a
    # second tick start 3 more).
    active_reviews = sum(1 for meta in live_pr.values() if meta.strip() == "review")
    review_slots = max(0, REVIEW_CONCURRENCY - active_reviews)
    if review_slots == 0:
        log(
            f"PR review: FACTORY_REVIEW_CONCURRENCY ({REVIEW_CONCURRENCY}) already "
            f"saturated by {active_reviews} in-flight review(s) in other ticks; "
            f"deferring {len(candidates)} candidate(s) to a later tick."
        )
        return all_ok
    if len(candidates) > review_slots:
        log(
            f"PR review: capping this tick at {review_slots} review(s) — "
            f"{active_reviews} already in flight in other ticks "
            f"(FACTORY_REVIEW_CONCURRENCY={REVIEW_CONCURRENCY})."
        )
        candidates = candidates[:review_slots]

    review_model, review_msg = select_cloud_model("review")
    use_basalt_review = False
    if review_model is None:
        if BASALT_REVIEW_ENABLED:
            basalt_ok, basalt_msg = check_basalt_available()
            if not basalt_ok:
                log(
                    f"PR review: pausing for {len(candidates)} PR(s) — {review_msg}; "
                    f"local Basalt fallback unavailable ({basalt_msg})."
                )
                return all_ok
            qwen_busy, qwen_reason = has_pending_qwen4_work(prs, load_pr_review_state())
            if qwen_busy:
                log(
                    f"PR review: cloud quota low ({review_msg}); draining {BASALT_MODEL} "
                    f"queue before switching Basalt to {BASALT_REVIEW_MODEL} "
                    f"({qwen_reason}). Deferring {len(candidates)} PR review(s)."
                )
                return all_ok
            review_model = BASALT_REVIEW_MODEL
            use_basalt_review = True
            log(
                f"PR review: cloud quota low ({review_msg}) and {BASALT_MODEL} queue "
                f"drained — switching Basalt to {BASALT_REVIEW_MODEL} for "
                f"{len(candidates)} PR(s)."
            )
        else:
            log(
                f"PR review: pausing for {len(candidates)} PR(s) — {review_msg}. "
                "PRs stay open without auto-merge until a cloud quota pool replenishes."
            )
            return all_ok
    else:
        log(f"PR review: reviewer selection — {review_msg}")

    # Review eligible PRs concurrently (capped by FACTORY_REVIEW_CONCURRENCY
    # for cloud reviews, or FACTORY_BASALT_REVIEW_CONCURRENCY=1 for local
    # Basalt deepseek-review so PRs do not split VRAM/bandwidth).
    max_review_workers = (
        min(max(1, BASALT_REVIEW_CONCURRENCY), len(candidates))
        if use_basalt_review
        else min(REVIEW_CONCURRENCY, len(candidates))
    )
    if max_review_workers > 1:
        results: list[bool] = []
        with concurrent.futures.ThreadPoolExecutor(
            max_workers=max_review_workers
        ) as pool:
            futures = [
                pool.submit(review_single_pr, pr, review_model, use_basalt=use_basalt_review)
                for pr in candidates
            ]
            for pr, future in zip(candidates, futures):
                try:
                    results.append(bool(future.result()))
                except Exception as exc:
                    # One failing review thread must never abort the batch
                    # or crash main().
                    log(
                        f"[PR {pr['number']}] Review thread error: "
                        f"{type(exc).__name__}: {exc}"
                    )
                    results.append(False)
        all_ok = all_ok and all(results)
    else:
        for pr in candidates:
            if not review_single_pr(pr, review_model, use_basalt=use_basalt_review):
                all_ok = False
    return all_ok


def sync_and_deploy_if_needed() -> None:
    """Continuous local deployment: fast-forward local main and rebuild the
    p4hub container whenever origin/main advances. Guarded by its own
    non-blocking deploy.lock so auto-deploy never waits on (or is delayed
    behind) active workers or reviews; an overlapping tick skips cleanly."""
    if AUTO_DEPLOY in ("false", "0"):
        return
    with stage_lock("deploy.lock") as acquired:
        if not acquired:
            log(
                "Auto-deploy: another factory tick is already deploying "
                "(deploy.lock held); skipping this tick."
            )
            return
        _sync_and_deploy_locked()


def _sync_and_deploy_locked() -> None:
    if not (REPO_ROOT / "docker-compose.yml").exists():
        log("Auto-deploy: docker-compose.yml not found; skipping deploy.")
        return

    # Fetch latest origin/main (never fail the factory run on git errors)
    fetch = run(["git", "fetch", "origin", "main"], cwd=REPO_ROOT, check=False)
    if fetch.returncode != 0:
        log("Auto-deploy: git fetch origin main failed; skipping deploy.")
        return

    origin_sha = run(
        ["git", "rev-parse", "origin/main"], cwd=REPO_ROOT, check=False
    ).stdout.strip()
    if not origin_sha:
        log("Auto-deploy: could not resolve origin/main SHA; skipping deploy.")
        return

    # Fast-forward local main only when we are on main and the checkout is clean
    branch_res = run(["git", "rev-parse", "--abbrev-ref", "HEAD"], cwd=REPO_ROOT, check=False)
    current_branch = branch_res.stdout.strip()
    status = run(["git", "status", "--porcelain"], cwd=REPO_ROOT, check=False).stdout.strip()
    if current_branch == "main" and not status:
        ff = run(
            ["git", "merge", "--ff-only", "origin/main"], cwd=REPO_ROOT, check=False
        )
        if ff.returncode == 0 and (ff.stdout or "").strip():
            log(f"Auto-deploy: fast-forwarded local main to {origin_sha[:12]}.")
        elif ff.returncode != 0:
            log("Auto-deploy: fast-forward of local main failed; continuing with origin/main.")
    else:
        log(
            f"Auto-deploy: on branch '{current_branch or '?'}' "
            f"(clean={not status}); not fast-forwarding local main."
        )

    # Compare against last deployed SHA and rebuild if needed
    last_sha = DEPLOY_STATE_FILE.read_text().strip() if DEPLOY_STATE_FILE.exists() else ""
    if last_sha == origin_sha:
        return

    log(f"Auto-deploy: origin/main advanced ({last_sha[:12] or 'none'} -> {origin_sha[:12]}); rebuilding container...")
    deploy = run(
        ["docker", "compose", "up", "-d", "--build"], cwd=REPO_ROOT, check=False
    )
    if deploy.returncode != 0:
        log("Auto-deploy: docker compose up failed; keeping previous deployed SHA.")
        return

    DEPLOY_STATE_FILE.write_text(origin_sha + "\n")
    log(f"Auto-deploy: deployed {origin_sha[:12]} successfully.")


def dispatch_ready_issues(args: argparse.Namespace) -> bool:
    """Fetch eligible `ready` issues and dispatch workers for them (local
    Basalt batch + cloud burst overflow, Gemini preferred with Claude
    fallback), in parallel per issue. Returns True
    when every dispatched issue completed successfully.

    Designed to run concurrently with review_open_prs() so local Basalt stays
    busy on new issues while Gemini Neon reviews existing PRs.
    """
    issues = fetch_ready_issues(issue_number=args.issue)
    if not issues:
        log("No eligible ready issues found.")
        return True

    # Skip issues that already have a live worker in another overlapping
    # tick (per-issue lock held): a slow sibling never blocks or is
    # double-dispatched, and this tick immediately considers the rest.
    in_flight = live_issue_locks()
    if in_flight:
        held = [i for i in issues if i["number"] in in_flight]
        for i in held:
            log(
                f"[#{i['number']}] Live worker in another factory tick "
                f"(tier: {in_flight[i['number']]}); skipping this tick."
            )
        issues = [i for i in issues if i["number"] not in in_flight]
        if not issues:
            log("All eligible ready issues already have live workers; nothing to dispatch.")
            return True

    # Dynamic dependency DAG scheduler: hold issues whose upstream
    # `Depends-On:` / `Blocked-By:` dependencies are still open, dispatch only
    # the unblocked frontier, and flag dependency cycles needs-human. This lets
    # issues be labeled `ready` at creation time without humans manually
    # holding back the label.
    blocked: list[dict] = []
    if DAG_ENABLED:
        dispatchable, blocked, cycles, meta = plan_ready_issue_dispatch(issues)
        for issue in blocked:
            deps = ", ".join(f"#{d}" for d in issue.get("open_dependencies", []))
            log(
                f"[#{issue['number']}] Held by dependency DAG: waiting on {deps} "
                "(keeping 'ready'; re-evaluated next tick)."
            )
        if cycles:
            if args.dry_run:
                for cyc in cycles:
                    path = list(dict.fromkeys(cyc))
                    log(
                        "Dependency cycle detected: "
                        + " -> ".join(f"#{n}" for n in path + [path[0]])
                    )
            else:
                flag_dependency_cycles(cycles, meta)
        total_ready = len(issues)
        issues = dispatchable
        if not issues:
            # Every ready issue is blocked or on a dependency cycle: return
            # before the Basalt health probe / worker dispatch phase so a
            # blocked tick never probes health or sizes a worker pool from an
            # empty issue list.
            log(
                f"Dependency DAG: all {total_ready} ready issue(s) are blocked or "
                "on a dependency cycle; nothing to dispatch this tick."
            )
            if args.dry_run:
                for i in blocked:
                    deps = ", ".join(f"#{d}" for d in i.get("open_dependencies", []))
                    print(
                        f"  - #{i['number']}: {i['title']} "
                        f"(author: @{i['author']['login']}) [BLOCKED, waiting on {deps}]"
                    )
            return True
    else:
        log("Dependency DAG scheduler disabled (FACTORY_DAG_ENABLED=false).")

    if args.dry_run:
        log(f"Unblocked issues ready for dispatch ({len(issues)}):")
        for i in issues:
            print(f"  - #{i['number']}: {i['title']} (author: @{i['author']['login']})")
        for i in blocked:
            deps = ", ".join(f"#{d}" for d in i.get("open_dependencies", []))
            print(
                f"  - #{i['number']}: {i['title']} "
                f"(author: @{i['author']['login']}) [BLOCKED, waiting on {deps}]"
            )
        return True

    # Basalt health probe: when the local inference server is offline,
    # switch to burst-only mode (cloud: Gemini preferred, Claude fallback)
    # while quota holds; normal Basalt-first routing resumes automatically on
    # a later tick once Basalt answers HTTP 200 again.
    # Also respect single-model GPU batching: while a local `deepseek-review`
    # batch is actively running on Basalt, do not start `qwen4` workers that
    # would thrash the loaded model.
    if basalt_review_active():
        log(
            f"Basalt currently running a {BASALT_REVIEW_MODEL} review batch; "
            f"pausing local {BASALT_MODEL} dispatch until the review batch completes."
        )
        local_capacity = 0
    else:
        basalt_ok, basalt_msg = check_basalt_available()
        if basalt_ok:
            local_capacity = MAX_CONCURRENCY
        else:
            log(f"Basalt unavailable ({basalt_msg}); entering burst-only mode.")
            local_capacity = 0

    # Live slot counting: count issue-<N>.lock flocks held by other factory
    # processes per tier so overlapping 60s ticks stay within
    # BASALT_MAX_CONCURRENCY / FACTORY_BURST_CONCURRENCY, and a slot freed
    # mid-flight is refillable on the very next tick.
    active_locks = count_active_issue_locks()
    basalt_in_use = active_locks["basalt"]
    burst_in_use = active_locks["burst"]
    if basalt_in_use:
        log(
            f"Live Basalt workers in other ticks: {basalt_in_use}/{MAX_CONCURRENCY}; "
            f"local dispatch capacity this tick: {max(0, local_capacity - basalt_in_use)}."
        )
    local_capacity = max(0, local_capacity - basalt_in_use)
    burst_capacity = max(0, BURST_CONCURRENCY - burst_in_use)

    local_batch = issues[:local_capacity]
    for i in local_batch:
        i.setdefault("worker_mode", "basalt")

    overflow = issues[local_capacity:]
    burst_batch: list[dict] = []
    if overflow and burst_capacity <= 0:
        log(
            f"Cloud burst slots all in use in other ticks "
            f"({burst_in_use}/{BURST_CONCURRENCY}); leaving {len(overflow)} "
            "overflow issue(s) ready for a later tick."
        )
    elif overflow:
        burst_ok, burst_msg = burst_fallback_enabled()
        if not burst_ok:
            if local_capacity == 0:
                log(
                    f"Cloud burst is disabled ({burst_msg}); leaving issue(s) "
                    "ready until Basalt recovers."
                )
        else:
            burst_model, quota_msg = select_cloud_model("burst")
            if burst_model:
                burst_batch = overflow[:burst_capacity]
                for i in burst_batch:
                    i["worker_mode"] = "gemini_burst"
                    i["burst_model"] = burst_model
                if local_capacity == 0:
                    log(
                        f"Local capacity exhausted; bursting {len(burst_batch)} issue(s) "
                        f"— {quota_msg}."
                    )
                else:
                    log(f"Basalt at capacity ({len(local_batch)}/{MAX_CONCURRENCY}); bursting {len(burst_batch)} overflow issue(s) — {quota_msg}")
            else:
                if local_capacity == 0:
                    log(
                        f"Local capacity exhausted and cloud burst unavailable ({quota_msg}); "
                        f"leaving {len(overflow)} issue(s) ready until Basalt recovers "
                        "or cloud quota replenishes."
                    )
                else:
                    log(f"Basalt at capacity; skipping cloud burst for {len(overflow)} overflow issue(s): {quota_msg}")

    batch = local_batch + burst_batch
    if not batch:
        log("Nothing to dispatch this tick; waiting cleanly.")
        return True
    log(f"Dispatching {len(batch)} issue(s) ({len(local_batch)} local Basalt, {len(burst_batch)} cloud burst)...")
    with concurrent.futures.ThreadPoolExecutor(max_workers=len(batch)) as pool:
        results = list(pool.map(process_issue, batch))

    return all(results)


def main() -> int:
    parser = argparse.ArgumentParser(description="p4hub lightweight software factory orchestrator")
    parser.add_argument("--dry-run", action="store_true", help="List eligible issues without running workers")
    parser.add_argument("--issue", type=int, default=None, help="Process a single specific issue number")
    parser.add_argument(
        "--dag",
        action="store_true",
        help="Render the active issue dependency DAG (ASCII + Mermaid) and exit",
    )
    args = parser.parse_args()

    if args.dag:
        # Read-only observability command: no dispatch, no lock, no API key.
        print(render_dependency_dag())
        return 0

    if not args.dry_run and not os.environ.get("BASALT_API_KEY"):
        print("ERROR: BASALT_API_KEY is not set. Run via: varlock run -- python3 scripts/factory.py", file=sys.stderr)
        return 1

    # No global tick lock: independent per-stage / per-item locks
    # (deploy.lock, issue-<N>.lock, pr-<N>.lock under STATE_DIR) let a
    # periodic launchd/cron tick overlap a slow in-flight tick freely — the
    # next tick can auto-deploy, review newly green PRs, and dispatch into
    # freed Basalt/burst slots while sibling workers are still running.
    if args.dry_run:
        return 0 if dispatch_ready_issues(args) else 1

    sync_and_deploy_if_needed()
    recover_failed_prs()

    # Run Neon PR reviews and DIRTY-PR conflict recovery CONCURRENTLY with
    # local Basalt issue dispatch so local Basalt stays busy on new `ready`
    # issues while the ~3-minute Gemini reviews run on cloud quota and
    # sibling PRs stuck DIRTY after a main merge update in parallel
    # (parallelize-first factory rule).
    with concurrent.futures.ThreadPoolExecutor(max_workers=3) as pool:
        review_future = pool.submit(review_open_prs)
        conflict_future = pool.submit(recover_dirty_prs)
        dispatch_future = pool.submit(dispatch_ready_issues, args)
        try:
            review_ok = review_future.result()
        except Exception as exc:
            # A crashing review loop must never mask the dispatch result.
            log(f"PR review loop raised: {type(exc).__name__}: {exc}")
            review_ok = False
        try:
            conflict_ok = conflict_future.result()
        except Exception as exc:
            # A crashing conflict loop must never mask the dispatch result.
            log(f"Conflict recovery loop raised: {type(exc).__name__}: {exc}")
            conflict_ok = False
        dispatch_ok = dispatch_future.result()

    if not review_ok:
        log("PR review loop reported failures this tick; will retry next tick.")
    if not conflict_ok:
        log("Conflict recovery loop reported failures this tick; will retry next tick.")

    return 0 if dispatch_ok else 1


if __name__ == "__main__":
    raise SystemExit(main())
