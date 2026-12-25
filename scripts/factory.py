#!/usr/bin/env python3
"""Lightweight software factory orchestrator for p4hub.

Watches GitHub Issues labeled `ready` (strictly authored by allowlisted
maintainers), provisions an isolated git worktree per issue, runs the
containerized `pi` coding worker against Basalt (qwen4), runs the local
verification gate, and opens a GitHub Pull Request.

Usage:
  varlock run -- python3 scripts/factory.py --dry-run
  varlock run -- python3 scripts/factory.py --issue 3
  varlock run -- python3 scripts/factory.py
"""

from __future__ import annotations

import argparse
import concurrent.futures
import fcntl
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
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
MAX_CONCURRENCY = int(os.environ.get("BASALT_MAX_CONCURRENCY", "2"))
MAX_RETRIES = int(os.environ.get("FACTORY_MAX_RETRIES", "2"))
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
BURST_CONCURRENCY = int(os.environ.get("FACTORY_BURST_CONCURRENCY", "2"))
BURST_MODEL = os.environ.get("FACTORY_BURST_MODEL", "gemini-helium-medium")
GEMINI_MIN_QUOTA_PCT = int(os.environ.get("FACTORY_GEMINI_MIN_QUOTA_PCT", "10"))
GEMINI_COOLDOWN_SECONDS = int(os.environ.get("FACTORY_GEMINI_COOLDOWN_SECONDS", "1800"))
GEMINI_COOLDOWN_FILE = Path(
    os.environ.get("FACTORY_GEMINI_COOLDOWN_FILE", "/tmp/p4hub-gemini-cooldown.json")
)

REPO_ROOT = Path(__file__).resolve().parent.parent
WORKTREES_DIR = REPO_ROOT.parent / f"{REPO_ROOT.name}-worktrees"
LOCK_FILE = Path(os.environ.get("FACTORY_LOCK_FILE", "/tmp/p4hub-factory.lock"))
AUTO_DEPLOY = os.environ.get("FACTORY_AUTO_DEPLOY", "true").strip().lower()
AUTO_MERGE = os.environ.get("FACTORY_AUTO_MERGE", "true").strip().lower() not in (
    "false",
    "0",
)
DEPLOY_STATE_FILE = Path(os.environ.get("FACTORY_DEPLOY_STATE_FILE", "/tmp/p4hub-deployed.sha"))


def log(msg: str) -> None:
    ts = datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
    print(f"[{ts}] {msg}", flush=True)


def run(
    cmd: list[str],
    *,
    cwd: Path | None = None,
    check: bool = True,
    capture: bool = True,
    env: dict[str, str] | None = None,
) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        cmd,
        cwd=str(cwd) if cwd else None,
        check=check,
        text=True,
        capture_output=capture,
        env=env,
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
        f"{retry_text}\n\n"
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
    gate_cmd = (
        "set -e; "
        "if [ -f backend/Cargo.toml ]; then "
        "  (cd backend && cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test); "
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


def parse_gemini_quota_pcts(usage_output: str) -> tuple[int | None, int | None]:
    """Parse (five_hour_pct, weekly_pct) remaining for Gemini Models from `agy usage`."""
    five_hr: int | None = None
    weekly: int | None = None
    for line in usage_output.splitlines():
        if "Gemini Models" not in line:
            continue
        m = re.search(r"(\d+)%", line)
        if not m:
            continue
        pct = int(m.group(1))
        if "Five Hour" in line:
            five_hr = pct
        elif "Weekly" in line:
            weekly = pct
    return five_hr, weekly


def record_gemini_cooldown(reason: str, seconds: int = GEMINI_COOLDOWN_SECONDS) -> None:
    resume_at = time.time() + seconds
    payload = {
        "resume_at": resume_at,
        "resume_at_iso": datetime.fromtimestamp(resume_at, timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "reason": reason[:300],
    }
    try:
        GEMINI_COOLDOWN_FILE.write_text(json.dumps(payload, indent=2) + "\n")
    except OSError:
        pass


def check_gemini_quota_available() -> tuple[bool, str]:
    """Check whether Gemini burst via `agy` is allowed (not in cooldown & above quota floor)."""
    if GEMINI_COOLDOWN_FILE.exists():
        try:
            data = json.loads(GEMINI_COOLDOWN_FILE.read_text())
            resume_at = float(data.get("resume_at", 0))
            if time.time() < resume_at:
                return False, f"in cooldown until {data.get('resume_at_iso', '?')} ({data.get('reason', '')})"
            GEMINI_COOLDOWN_FILE.unlink(missing_ok=True)
        except (OSError, ValueError):
            pass

    if not Path(AGY_BIN).exists():
        return False, f"agy binary not found at {AGY_BIN}"

    res = run([AGY_BIN, "usage"], check=False)
    if res.returncode != 0:
        return False, f"agy usage check failed: {(res.stderr or res.stdout).strip()[:200]}"

    five_hr, weekly = parse_gemini_quota_pcts(res.stdout)
    if five_hr is None and weekly is None:
        return False, "could not parse Gemini quota from `agy usage`"

    if five_hr is not None and five_hr <= GEMINI_MIN_QUOTA_PCT:
        return False, f"Gemini 5h quota remaining {five_hr}% <= floor {GEMINI_MIN_QUOTA_PCT}%"
    if weekly is not None and weekly <= GEMINI_MIN_QUOTA_PCT:
        return False, f"Gemini weekly quota remaining {weekly}% <= floor {GEMINI_MIN_QUOTA_PCT}%"

    return True, f"Gemini quota ok (5h={five_hr}%, weekly={weekly}%)"


def is_quota_error(text: str) -> bool:
    lowered = text.lower()
    return any(
        token in lowered
        for token in ("quota", "rate limit", "429", "resource exhausted", "limit reached", "too many requests")
    )


def run_gemini_burst(issue: dict, worktree: Path, prompt: str) -> tuple[bool, str, bool]:
    """Run an overflow issue on Gemini via `agy -p`. Returns (ok, output, quota_exhausted)."""
    num = issue["number"]
    log(f"[#{num}] Bursting to Antigravity ({BURST_MODEL})...")
    res = run(
        [
            AGY_BIN,
            "--mode",
            "auto",
            "--sandbox",
            "--model",
            BURST_MODEL,
            "-p",
            prompt,
        ],
        cwd=worktree,
        check=False,
    )
    combined = f"{res.stdout or ''}\n{res.stderr or ''}".strip()
    if res.returncode != 0:
        if is_quota_error(combined):
            record_gemini_cooldown(combined)
            log(f"[#{num}] Gemini quota exhausted; entering cooldown and returning issue to ready queue.")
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


def process_issue(issue: dict) -> bool:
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
            for attempt in range(1, MAX_RETRIES + 1):
                prompt = build_prompt(issue, retry_error=retry_error)
                ok, summary, quota_hit = run_gemini_burst(issue, worktree, prompt)
                if quota_hit:
                    # Leave `ready` intact so Basalt picks it up once a local slot opens
                    set_labels(num, remove=["in-progress"])
                    return True
                last_summary = summary
                if not ok:
                    retry_error = summary
                    print(f"[#{num}] Gemini burst error: {retry_error[:300]}")
                    continue
                ok, gate_msg = run_verification_gate(worktree)
                if ok:
                    verified = True
                    bursted = True
                    print(f"[#{num}] Verification gate passed after Gemini burst.")
                    break
                retry_error = gate_msg
                print(f"[#{num}] Verification gate failed after Gemini burst: {gate_msg}")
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
                worker_res = run(
                    [
                        "docker",
                        "run",
                        "--rm",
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
                )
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
            engine_note = f"Overflow-bursted to Antigravity (`{BURST_MODEL}`) while Basalt was at capacity.\n\n"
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
        if AUTO_MERGE:
            am_res = run(
                [
                    "gh",
                    "pr",
                    "merge",
                    pr_url,
                    "--repo",
                    REPO,
                    "--auto",
                    "--squash",
                    "--delete-branch",
                ],
                cwd=worktree,
                check=False,
            )
            if am_res.returncode == 0:
                log(f"[#{num}] Enabled GitHub auto-merge (squash) on {pr_url}")
            else:
                log(f"[#{num}] Could not enable auto-merge: {(am_res.stderr or am_res.stdout).strip()[:200]}")
        set_labels(num, remove=["in-progress", "ready"])
        return True

    finally:
        if worktree.exists():
            run(["git", "worktree", "remove", "--force", str(worktree)], cwd=REPO_ROOT, check=False)


def sync_and_deploy_if_needed() -> None:
    """Continuous local deployment: fast-forward local main and rebuild the
    p4hub container whenever origin/main advances."""
    if AUTO_DEPLOY in ("false", "0"):
        return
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


def main() -> int:
    parser = argparse.ArgumentParser(description="p4hub lightweight software factory orchestrator")
    parser.add_argument("--dry-run", action="store_true", help="List eligible issues without running workers")
    parser.add_argument("--issue", type=int, default=None, help="Process a single specific issue number")
    args = parser.parse_args()

    if not args.dry_run and not os.environ.get("BASALT_API_KEY"):
        print("ERROR: BASALT_API_KEY is not set. Run via: varlock run -- python3 scripts/factory.py", file=sys.stderr)
        return 1

    # Acquire a non-blocking lockfile so periodic launchd/cron ticks never overlap
    lock_fh = open(LOCK_FILE, "w")
    try:
        fcntl.flock(lock_fh.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)
    except BlockingIOError:
        log("Another factory run is already in progress; exiting.")
        return 0

    try:
        if not args.dry_run:
            sync_and_deploy_if_needed()

        issues = fetch_ready_issues(issue_number=args.issue)
        if not issues:
            log("No eligible ready issues found.")
            return 0

        if args.dry_run:
            log(f"Eligible issues ({len(issues)}):")
            for i in issues:
                print(f"  - #{i['number']}: {i['title']} (author: @{i['author']['login']})")
            return 0

        local_batch = issues[:MAX_CONCURRENCY]
        for i in local_batch:
            i.setdefault("worker_mode", "basalt")

        overflow = issues[MAX_CONCURRENCY:]
        burst_batch: list[dict] = []
        if overflow and BURST_ENABLED and BURST_CONCURRENCY > 0:
            quota_ok, quota_msg = check_gemini_quota_available()
            if quota_ok:
                burst_batch = overflow[:BURST_CONCURRENCY]
                for i in burst_batch:
                    i["worker_mode"] = "gemini_burst"
                log(f"Basalt at capacity ({len(local_batch)}/{MAX_CONCURRENCY}); bursting {len(burst_batch)} overflow issue(s) to {BURST_MODEL} ({quota_msg}).")
            else:
                log(f"Basalt at capacity; skipping Gemini burst for {len(overflow)} overflow issue(s): {quota_msg}")

        batch = local_batch + burst_batch
        log(f"Dispatching {len(batch)} issue(s) ({len(local_batch)} local Basalt, {len(burst_batch)} Gemini burst)...")
        with concurrent.futures.ThreadPoolExecutor(max_workers=len(batch)) as pool:
            results = list(pool.map(process_issue, batch))

        return 0 if all(results) else 1
    finally:
        fcntl.flock(lock_fh.fileno(), fcntl.LOCK_UN)
        lock_fh.close()


if __name__ == "__main__":
    raise SystemExit(main())
