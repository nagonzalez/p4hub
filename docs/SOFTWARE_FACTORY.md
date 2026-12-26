# p4hub Software Factory Architecture

This document describes the lightweight, hybrid **software factory** for building and maintaining **p4hub** — a high-performance, modern web application with API and MCP support for managing Perforce environments at scale.

## Goals

- **Hands-off execution:** File a well-scoped GitHub Issue, apply the `ready` label, and let the factory implement, verify, and open a PR without manual babysitting.
- **Zero-cost local execution by default:** Run day-to-day coding tasks on a local inference server running Basalt (`qwen4`, 131k context, 2 concurrent slots).
- **Cloud reasoning when it counts:** Use Google AI Pro / Antigravity (**Gemini Neon** and **Gemini Helium**) for architecture, planning, hard escalations, and optional burst capacity.
- **Learn as we go:** Start with a small, transparent, in-repo orchestrator and open-source tools so every step is easy to inspect and debug.

---

## End-to-End Flow: Phone Issue to Merged PR

```text
  ===========================================================================
  1. YOU (PHONE / AWAY)
  ===========================================================================
     Open GitHub mobile app -> Create Issue #N in nagonzalez/p4hub
     Add label: [ready]  (optional: [tier:local], [tier:cloud], [burst-ok])
                                      |
                                      v
  ===========================================================================
  2. GITHUB CLOUD (Public Repo: nagonzalez/p4hub)
  ===========================================================================
     * Stores Issue #N (public, read-only to outsiders)
     * Enforces main ruleset (PR + squash-merge only, no direct pushes)
                                      |
           Polled every 60s via `gh`  |  (outbound HTTPS only -- no inbound
           (only accepts author ==    |   ports or webhooks needed on-prem!)
            nagonzalez + [ready])     |
                                      v
  ===========================================================================
  3. ON-PREM ORCHESTRATOR HOST (<orchestrator-host> -- Always On)
  ===========================================================================
     +---------------------------------------------------------------------+
     | A. POLLER DAEMON (launchd / cron, every 60s)                        |
     |    Runs: varlock run -- python3 scripts/factory.py                  |
     |    * Checks GitHub for [ready] issues authored by @nagonzalez       |
     |    * Ignores comments from non-allowlisted users                    |
     |    * Labels issue [in-progress]                                     |
     |    * Creates sibling git worktree: ../p4hub-worktrees/issue-N       |
     |      on branch: factory/issue-N                                     |
     +----------------------------------+----------------------------------+
                                        | (up to 2 workers in parallel)
                                        v
     +---------------------------------------------------------------------+
     | B. ORBSTACK / DOCKER (`p4hub-worker` container, sandboxed)          |
     |    Mounts ONLY: ../p4hub-worktrees/issue-N -> /workspace            |
     |    (No GitHub creds, no host filesystem access)                     |
     |                                                                     |
     |    1. `pi` reads AGENTS.md + Issue #N + maintainer comments         |
     |    2. `pi` edits code & runs tools inside /workspace                |
     |       <--------------------------->                                 |
     |       HTTP API (LAN)                                                |
     |       [4. ON-PREM INFERENCE SERVER: <llm-host>:8080]                |
     |       Runs `qwen4` (131k ctx, 2 concurrent slots)                   |
     |                                                                     |
     |    3. Verification Gate (inside container, cached Cargo + pnpm):    |
     |       * cargo fmt --check && cargo clippy -D warnings && cargo test |
     |       * pnpm typecheck && vitest run && vite build                  |
     |       * Fail? -> Feed error back to `pi` (up to 2 retries)          |
     |       * Still failing? -> Label [needs-human] + comment on issue    |
     +----------------------------------+----------------------------------+
                                        | (Verification Gate PASSED)
                                        v
     +---------------------------------------------------------------------+
     | C. HOST GIT & PR HANDOFF (back in scripts/factory.py)               |
     |    * git commit + git push origin factory/issue-N                   |
     |    * gh pr create --body "Closes #N ..."                            |
     |    * Removes [ready] & [in-progress], deletes worktree              |
     +----------------------------------+----------------------------------+
                                        |
                                        v
  ===========================================================================
  5. GITHUB CLOUD CI (`ubuntu-latest` GitHub-hosted runners)
  ===========================================================================
     * Runs CI: Hygiene & Scripts + Backend (Rust) + Frontend (React/Vite)
     * All 3 checks turn GREEN
                                        |
                                        v
  ===========================================================================
  6. YOU (PHONE / AWAY)
  ===========================================================================
     GitHub mobile notification -> Review diff -> Tap "Squash and merge"
     -> `main` updated, branch deleted, Issue #N auto-closed!
```

### On-Prem Always-On Checklist (`<orchestrator-host>` & `<llm-host>`)

Zero inbound internet ports are required because `<orchestrator-host>` polls GitHub outbound over HTTPS. Endpoint defaults live in [.env.schema](../.env.schema) (LLM inference at `http://localhost:8080/v1`, p4hub API/MCP at `http://localhost:3001`); contributors point them at their own LAN hosts via a gitignored `.env.local`:

- **Inference server (`<llm-host>:8080`):** Always on, serving `qwen4` (2 concurrent slots). `.env.schema` defaults to `http://localhost:8080/v1`; override `BASALT_OPENAI_BASE_URL` / `BASALT_ANTHROPIC_BASE_URL` in `.env.local` for your own host.
- **OrbStack / Docker (`<orchestrator-host>`):** Running to execute sandboxed `p4hub-worker` containers.
- **Poller (`launchd` / `cron` on `<orchestrator-host>`):** Runs `varlock run -- python3 scripts/factory.py` on a 60s interval. There is no global tick lock: overlapping ticks are safe because every stage/item takes its own non-blocking lock (see [Independent Per-Stage Locks](#independent-per-stage-locks-no-batch-barriers)).
- **Unattended secrets:** Stored in a prompt-free backend (`chmod 600` local file outside git or Google Cloud Secret Manager) so background runs never stall on interactive Keychain prompts.
- **Power settings:** `<orchestrator-host>` configured not to sleep when the display is off.

---

## Core Components

1. **Task Queue — GitHub Issues**
   - Every unit of work is a GitHub Issue with clear scope and acceptance criteria.
   - Managed via `gh` CLI and GitHub labels (no external database required to start).

2. **Orchestrator — Lightweight In-Repo Runner**
   - Polls (or runs on demand / cron) for issues labeled `ready`.
   - Enforces the local concurrency cap (`BASALT_MAX_CONCURRENCY=2`) so the local inference server stays fast and responsive.
   - Creates isolated git worktrees, invokes the worker CLI, runs the verification gate, handles retries/escalation, and opens PRs via `gh pr create`.

3. **Isolated Workspaces — `git worktree`**
   - Each active issue gets a dedicated sibling worktree (e.g., `../p4hub-worktrees/issue-<N>`) on branch `factory/issue-<N>`.
   - Workers share `.git` history and `.env.schema` without ever stepping on each other's files.
   - Worktrees are cleaned up automatically after PR creation or abandonment.

4. **Local Execution Worker — `pi` (`pi-coding-agent`)**
   - Minimal, open-source terminal coding agent (`read`, `write`, `edit`, `bash`) with headless JSON/print/RPC support.
   - Configured via `BASALT_OPENAI_BASE_URL` / `BASALT_ANTHROPIC_BASE_URL` from [.env.schema](../.env.schema) (e.g. `http://<llm-host>:8080/v1`), with per-machine overrides in `.env.local`; uses `qwen4` (`131072` context).
   - Launched via `varlock run` so secrets are injected at runtime and redacted from logs.

5. **Verification Gate (Backpressure)**
   - Automated checks every worker must pass before opening a PR:
     - Formatter & linter
     - Type checking
     - Unit & integration tests (including a containerized/mocked `p4d` harness once Perforce integration lands)
     - Production build & UI smoke tests
   - Failures are fed back to the worker for automatic repair up to a configured retry cap (e.g., 3 attempts).

6. **Delivery — Human-Reviewed PRs (Squash Merge Only)**
   - **Never commit directly to `main`.** All changes (human and factory) go through feature branches and GitHub Pull Requests.
   - Passing branches open a PR linked to the originating issue (`Closes #<N>`) with a summary and verification output.
   - All PRs are **squash-merged** into `main` to keep history clean and linear. Every factory PR must first pass the isolated **Gemini Neon (XHigh) PR review loop** (see below) before GitHub auto-merge is armed.

---

## Parallelism & Throughput (Parallelize-First)

The factory is built around a **Parallelize-First** principle: every stage of the pipeline is designed to run as much safe work in parallel as possible, within strict capacity and isolation limits:

- **No batch barriers.** The orchestrator has no global tick lock: a slow 10–15 minute worker never stalls the next 60s tick's auto-deploy, Neon PR reviews, or dispatch into freed Basalt/burst slots. Each stage/item takes its own independent non-blocking lock (see [Independent Per-Stage Locks](#independent-per-stage-locks-no-batch-barriers)).
- **Reviews run concurrently with dispatch.** `review_open_prs()` executes on every factory tick independently of new-issue dispatch — open PR reviews and fresh issue workers make progress in the same cycle, never serialized behind each other. Multiple open PRs are reviewed **concurrently** (bounded by `FACTORY_REVIEW_CONCURRENCY`, default **3**), and a newly opened, CI-green PR is picked up by the very next tick even while sibling workers are still running.
- **Multi-server `p4` queries fan out.** Any code path that queries several commit servers (health probes, topology data, `CliP4Client` record fetches) issues the per-server queries concurrently, respecting the repo's Multi-Commit-Server-First convention.
- **Independent verification steps run in parallel.** The verification gate's hygiene, backend, and frontend checks are independent and can be executed concurrently; only their aggregate result gates the PR.
- **Issues are sliced for concurrency.** Epics are decomposed into small, non-overlapping slices (disjoint files/areas) so multiple `pi` workers can run simultaneously without worktree or file conflicts.
- **Throughput is capped, correctness is not.** Concurrency always stays within `BASALT_MAX_CONCURRENCY` (local `qwen4` slots) and `FACTORY_BURST_CONCURRENCY` (cloud overflow, default **4** — backed by both the Gemini and Claude quota pools), and every worker keeps an isolated `git worktree` branch. Parallelism never means shared branches, racing commits, or exceeding hardware/quota limits — when capacity is exhausted, issues simply stay `ready` until a slot frees up. Live per-tier lock counting (below) keeps these caps respected **across overlapping ticks**, not just within one.

---

## Independent Per-Stage Locks (No Batch Barriers)

The orchestrator deliberately has **no global tick lock**. Instead, every stage and item takes its own independent, **non-blocking** `fcntl.flock` under the factory state directory (`FACTORY_STATE_DIR`, default `/tmp/p4hub-factory/`). A contended lock is never waited on: the losing tick skips that stage cleanly and re-evaluates it on the next 60s tick.

| Lock | Scope | Guarantees |
| :--- | :--- | :--- |
| `deploy.lock` | Auto-deploy (`sync_and_deploy_if_needed()`) | Fast-forwards local `main` and rebuilds the container without ever waiting on workers or reviews; an overlapping tick skips the deploy cleanly. |
| `pr-<num>.lock` | One pull request — shared by CI auto-recovery (`recover_failed_prs()`, tagged `recovery`) and the Neon review/fix loop (`review_single_pr()`, `retry_deferred_review_fix()`, tagged `review`) | The same PR is never recovered, reviewed, or fix-looped concurrently by two ticks, while **distinct PRs run fully concurrently**. Review-tagged locks are counted live across overlapping ticks, so the TOTAL number of in-flight Neon reviews never exceeds `FACTORY_REVIEW_CONCURRENCY` (default **3**): each tick caps its review dispatch to `max(0, FACTORY_REVIEW_CONCURRENCY − active review locks)`, excluding PRs whose locks are already held by other ticks *before* applying that cap so unlocked newly opened PRs are never starved behind in-flight locks. A newly opened, CI-green PR is picked up immediately even while other workers are still running. |
| `issue-<num>.lock` | One issue dispatch (`process_issue()`) | Never double-dispatches the same issue. While held, the lock file records the worker tier (`basalt` or `burst`), enabling **live slot counting**: each tick counts the `issue-*.lock` flocks currently held per tier, subtracts them from `BASALT_MAX_CONCURRENCY` (2) / `FACTORY_BURST_CONCURRENCY` (4), and skips issues whose lock is already live. A slot freed mid-flight is therefore refillable on the very next tick without waiting for sibling workers to finish. |

Safety properties:

- **No double-dispatch / no double-review:** both guards are non-blocking `fcntl.flock` acquisitions — a tick that cannot take `issue-<N>.lock` or `pr-<N>.lock` skips the item this tick (a clean skip, never a failure).
- **Caps hold across overlapping ticks:** live tier counting keeps total Basalt and cloud-burst usage within `BASALT_MAX_CONCURRENCY` / `FACTORY_BURST_CONCURRENCY` even when several ticks run at once; the in-process `BASALT_WORKER_SEMAPHORE` additionally caps Basalt within a single tick.
- **Crash-safe cleanup:** `flock` lives on the open file descriptor and is released by the kernel automatically on process exit or crash — no PID files, no stale-lock surgery. Stale `issue-*.lock` metadata files (detected as unheld while probing) are removed safely.
- **No flock + unlink double-acquire:** after every successful `flock`, acquisition re-verifies that the lock path still resolves to the locked inode (`os.fstat` vs `os.stat`) and retries on a fresh open if a concurrent stale-lock cleanup unlinked it; the cleaner likewise re-verifies the inode before `unlink()`. Mutual exclusion therefore holds even when probing races acquisition.
- **No lost updates on shared state:** `FACTORY_PR_RECOVERY_STATE_FILE` / `FACTORY_REVIEW_STATE_FILE` are mutated only through short-lived read-modify-write helpers (`update_pr_recovery_state()` / `update_pr_review_state()`) that take a blocking flock on a sidecar lock file, freshly load the JSON from disk, apply the per-PR mutation, and atomically replace the file (temp file + `os.replace`) — overlapping ticks recovering/reviewing distinct PRs can never clobber each other's attempt counts, round counters, approved SHAs, or deferred fix verdicts.

| Variable | Default | Purpose |
| :--- | :--- | :--- |
| `FACTORY_STATE_DIR` | `"/tmp/p4hub-factory"` | Directory holding the independent `deploy.lock`, `issue-<N>.lock`, and `pr-<N>.lock` flocks. |
| `FACTORY_REVIEW_CONCURRENCY` | `"3"` | Max open PRs under review concurrently across ALL overlapping ticks (live `review`-tagged `pr-<N>.lock` counting caps each tick's dispatch; reviews also run in parallel with Basalt issue dispatch). |

---

## Security & Trust Boundary (Public Repo Guardrails)

An autonomous coding agent triggered by GitHub Issues is a high-value target for **prompt injection** if untrusted users can file issues or comment on a public repo. The factory enforces defense-in-depth:

1. **Strict Author Allowlist:** The orchestrator only processes issues **authored by `nagonzalez`** (or explicitly approved maintainer accounts). Untrusted issue bodies and PRs from external users are never passed to workers.
2. **Maintainer-Only Trigger Label:** Only repository collaborators can apply GitHub labels; requiring the `ready` label adds a second gate before any worker starts.
3. **Comment Filtering:** Workers only ingest issue descriptions and comments authored by allowlisted maintainers — drive-by comments from external accounts are ignored.
4. **Branch Protection on `main`:** Direct pushes to `main` are disabled; PRs and squash-merges are enforced at the GitHub repository level.
5. **Least-Privilege Worker Environment:** Workers only receive the secrets required to run (`BASALT_API_KEY` for local LLM inference) and never hold production deploy credentials or admin tokens.
6. **Optional Private Mode:** Making `p4hub` private while the factory is still being hardened eliminates external untrusted traffic completely until public launch.

---

## Hybrid Model Routing

| Role | Engine | Model | Trigger / Use Case |
| :--- | :--- | :--- | :--- |
| **Architect, Planner & Reviewer** | Antigravity (App / `agy` CLI) | **Gemini Neon** | System design, decomposing epics into small issues, hard debugging, PR reviews (automated for factory PRs via the [isolated PR review loop](#isolated-gemini-neon-xhigh-pr-review-loop)) |
| **Default Execution Workers** (max 2 parallel) | `pi` + `varlock run` | **Basalt `qwen4`** | Well-scoped features, tests, refactors, docs, and test-fix retry loops |
| **Escalation** | Antigravity (`agy` CLI / App) | **Gemini Neon** | Issues labeled `tier:cloud`, or local workers that fail verification after max retries — wired via the `FACTORY_ESCALATE_CMD` hook (see below) |
| **Optional Burst** | Antigravity (`agy` CLI / App) | **Gemini Helium** (fallback: **Claude Sonnet**) | Issues labeled `burst-ok` when both Basalt slots (`2/2`) are busy and a cloud quota pool has headroom — and **automatically in burst-only mode whenever Basalt is offline** (see below) |
| **Quota Fallback** | Antigravity (`agy` CLI / App) | **Claude Sonnet 5.5** (bursts) / **Claude Opus 5.5** (reviews & escalations) | Automatic fallback on the separate `Claude and GPT models` quota pool whenever the Gemini pool drops to/below its floor or enters cooldown (see [Gemini → Claude Quota Fallback](#gemini--claude-quota-fallback)) |

---

## Phase 4 Hybrid Escalation Hook (`FACTORY_ESCALATE_CMD`)

The orchestrator supports an optional cloud escalation hook via the `FACTORY_ESCALATE_CMD` environment variable (default: empty / disabled). It is executed through a shell and receives the issue context via environment variables:

- `FACTORY_ISSUE_NUMBER` — the GitHub issue number being worked on.
- `FACTORY_WORKTREE` — the isolated git worktree path (`../p4hub-worktrees/issue-<N>`) containing the branch `factory/issue-<N>`.
- `FACTORY_PROMPT_FILE` — path to a temporary file with the full worker prompt (issue body, allowlisted comments, and any prior verification-failure context).

Behavior:

1. **`tier:cloud` issues** are escalated immediately (the local `qwen4` worker is skipped) when `FACTORY_ESCALATE_CMD` is configured. When it is not set, the orchestrator skips the issue with a clear log line so a human can handle it via Antigravity manually.
2. **Exhausted local retries:** if the local `qwen4` worker fails the verification gate `FACTORY_MAX_RETRIES` times and `FACTORY_ESCALATE_CMD` is set, the issue is escalated with the latest failure context. If the hook is not set, the issue is labeled `needs-human` (existing behavior) with an explanatory comment.
3. **Same gate after escalation:** whatever the escalation command produces in the worktree must still pass the full verification gate before a PR is opened; failures fall back to the `needs-human` path.

Example: `FACTORY_ESCALATE_CMD='agy --prompt-file "$FACTORY_PROMPT_FILE" --worktree "$FACTORY_WORKTREE"'`.

---

## Automatic Basalt-Offline Burst-Only Failover

The orchestrator is resilient to local Basalt downtime. On every factory tick, `main()` probes the local inference server before dispatching ready issues:

- **Health probe:** `check_basalt_available()` in `scripts/factory.py` issues an HTTP `GET` to `{BASALT_OPENAI_BASE_URL.rstrip('/')}/models` using Python stdlib `urllib.request`, with an `Authorization: Bearer <BASALT_API_KEY>` header (when the key is set) and a short timeout controlled by `FACTORY_BASALT_HEALTH_TIMEOUT` (default `5` seconds). HTTP 200 means healthy; connection errors, DNS failures, timeouts, and non-200 statuses are all treated as "Basalt unavailable" with a human-readable reason.
- **Basalt healthy:** normal Basalt-first routing — up to `BASALT_MAX_CONCURRENCY` local `pi` (`qwen4`) slots, plus up to `FACTORY_BURST_CONCURRENCY` (default **4**) overflow issues burst to the cloud (Gemini pool preferred, Claude fallback pool — see [Gemini → Claude Quota Fallback](#gemini--claude-quota-fallback)) when a pool's quota is available.
- **Basalt unavailable:** the orchestrator logs a clear timestamped line (`Basalt unavailable (...); entering burst-only mode.`), sets effective local capacity to `0`, and treats every queued ready issue as overflow for that tick. If `select_cloud_model("burst")` finds a usable pool (quota above the floor, not in cooldown — Gemini preferred, Claude fallback), up to `FACTORY_BURST_CONCURRENCY` issues are dispatched directly to cloud burst (`worker_mode = "gemini_burst"`). If **both** pools are below their floors or in cooldown, issues stay `ready` and the factory waits cleanly until either Basalt recovers or a cloud quota pool replenishes.
- **Automatic recovery:** as soon as a later tick gets HTTP 200 from `{BASALT_OPENAI_BASE_URL}/models`, the orchestrator returns to normal Basalt-first routing with no manual intervention.
- **PR fixes follow the same rule:** when a PR needs a fix commit (CI auto-recovery in `recover_failed_prs()` or review-fix commits in `apply_review_fixes()`) and Basalt is unavailable, the fix falls back to `run_cloud_burst()` when cloud bursting is enabled (`FACTORY_BURST_ENABLED` true and `FACTORY_BURST_CONCURRENCY > 0`) and either quota pool is available; otherwise the fix is skipped cleanly (without burning recovery attempts or re-running the reviewer) until Basalt or quota is available. A skipped review fix persists its verdict as `pending_fix_verdict` in the PR review state, so a later tick retries only the fix worker — never a duplicate cloud review of the same head SHA.

### Gemini → Claude Quota Fallback

`agy usage` reports **two independent quota pools**, and `scripts/factory.py` tracks the remaining 5-hour and weekly percentages for each, with **separate cooldown files** per pool (`/tmp/p4hub-gemini-cooldown.json` and `/tmp/p4hub-claude-cooldown.json`) so exhausting one pool never pauses the other:

```text
Quota:
Gemini Models          Weekly Limit Remaining     93%   2026-12-31 18:46 PST
Gemini Models          Five Hour Limit Remaining  74%   2026-12-24 23:46 PST
Claude and GPT models  Weekly Limit Remaining     100%
Claude and GPT models  Five Hour Limit Remaining  100%
```

`select_cloud_model(role)` picks the model for each role: it prefers the Gemini model whenever the Gemini pool is above its floor, otherwise it falls back to the Claude model when the Claude pool is above its floor, and only pauses cleanly when **both** pools are exhausted or in cooldown:

| Role | Preferred (Gemini pool) | Fallback (Claude and GPT models pool) | Selection env vars |
| :--- | :--- | :--- | :--- |
| **Burst** (issue overflow & Basalt-offline fix commits) | `gemini-helium-medium` | **Claude Sonnet** `claude-sonnet-5-5-medium` | `FACTORY_BURST_MODEL` / `FACTORY_CLAUDE_BURST_MODEL` |
| **Review** (isolated PR review loop) | `gemini-4-neon-medium` | **Claude Opus** `claude-opus-5-5-medium` | `FACTORY_REVIEW_MODEL` / `FACTORY_CLAUDE_REVIEW_MODEL` |
| **Escalate** (final review-fix round before needs-human) | `gemini-4-neon-medium` | **Claude Opus** `claude-opus-5-5-medium` | `FACTORY_REVIEW_ESCALATE_MODEL` / `FACTORY_CLAUDE_ESCALATE_MODEL` |

Every selection is logged with the chosen model & pool (e.g. `Gemini quota low (8% 5h); falling back to claude-sonnet-5-5-medium (100% 5h)`), and PR review/approval comments name the actual reviewer model, including when it is a Claude fallback.

### Failover Environment Variables

| Variable | Default | Purpose |
| :--- | :--- | :--- |
| `FACTORY_BASALT_HEALTH_TIMEOUT` | `"5"` | Seconds to wait for the `{BASALT_OPENAI_BASE_URL}/models` health probe before declaring Basalt offline. |
| `FACTORY_BURST_ENABLED` | `"true"` | Set `"false"`/`"0"` to disable cloud bursting entirely (burst-only mode then waits for Basalt instead of falling back). |
| `FACTORY_BURST_CONCURRENCY` | `"4"` | Max issues dispatched per tick to cloud burst (both in overflow and burst-only mode). Raised from `2` to `4`: cloud burst capacity is backed by two independent quota pools (Gemini + Claude fallback), so large issue waves drain significantly faster. |
| `FACTORY_GEMINI_MIN_QUOTA_PCT` | `"10"` | Safety floor: the Gemini pool is skipped when remaining 5-hour or weekly quota drops to or below this percentage. |
| `FACTORY_CLAUDE_MIN_QUOTA_PCT` | `"10"` | Safety floor for the `Claude and GPT models` fallback pool. |
| `FACTORY_CLAUDE_BURST_MODEL` | `"claude-sonnet-5-5-medium"` | Claude fallback model for issue bursts. |
| `FACTORY_CLAUDE_REVIEW_MODEL` | `"claude-opus-5-5-medium"` | Claude fallback model for the isolated PR reviewer. |
| `FACTORY_CLAUDE_ESCALATE_MODEL` | `"claude-opus-5-5-medium"` | Claude fallback model for the final cloud escalation round. |
| `FACTORY_CLAUDE_COOLDOWN_FILE` | `"/tmp/p4hub-claude-cooldown.json"` | Separate cooldown file for the Claude pool (Gemini uses `FACTORY_GEMINI_COOLDOWN_FILE`). |

Related quota/cooldown settings reused by the failover path: `FACTORY_GEMINI_COOLDOWN_SECONDS` (shared by both pools), `FACTORY_GEMINI_COOLDOWN_FILE`, `FACTORY_AGY_BIN`, `FACTORY_BURST_MODEL`.

---

## Isolated Gemini Neon (XHigh) PR Review Loop

Every factory PR gets an **adversarial second pair of eyes** before it can merge: a fresh, isolated read-only review by the cloud reviewer — **Gemini Neon (Medium)** (`gemini-4-neon-medium`), or **Claude Opus (Medium)** (`claude-opus-5-5-medium`) when the Gemini quota pool is exhausted or in cooldown — followed by an automatic fix loop back to the local `pi` (`qwen4`) worker whenever changes are requested.

Flow (executed by `review_open_prs()` in `scripts/factory.py` on every factory tick, right after CI auto-recovery):

1. **Selection:** open PRs in the repo whose branch starts with `factory/issue-` and whose author is in `ALLOWED_AUTHORS` are candidates. A PR is only reviewed when every `statusCheckRollup` check has `COMPLETED` with `SUCCESS` (no pending or failed checks) and its current `headRefOid` has not already been reviewed.
2. **Quota-safe pause:** the orchestrator picks the reviewer via `select_cloud_model("review")` (Gemini Neon preferred, Claude Opus fallback) before invoking `agy`. If **both** quota pools are below their floors or in cooldown, the run **pauses/skips** with a clear log line — the PR simply stays open without auto-merge until a pool replenishes. A mid-review `429`/quota error records the cooldown for that pool only and skips the round without marking `needs-human`.
3. **Isolated read-only review:** `agy` runs in plan/sandbox mode and receives **only** `AGENTS.md`, the linked issue title/body (fetched strictly from allowlisted authors), and `gh pr diff <pr>` (safely truncated for huge diffs). The reviewer must reply with a strict JSON object: `{"verdict": "APPROVE" | "REQUEST_CHANGES", "summary": "...", "findings": [{"severity": "high|medium|low", "file": "...", "comment": "..."}]}` (parsed robustly even when wrapped in a markdown ```json fence).
4. **On `APPROVE`:** the head SHA is recorded as approved in `FACTORY_REVIEW_STATE_FILE`, a concise approval comment naming the actual reviewer model (Gemini Neon (XHigh), or the Claude Opus fallback when used) + summary is posted, and GitHub auto-merge is armed (`gh pr merge <pr> --auto --squash --delete-branch`).
5. **On `REQUEST_CHANGES`:** the findings are posted as a PR comment and the PR's round counter is incremented. Within the round cap, the PR branch is checked out in a temporary sibling worktree (`../p4hub-worktrees/pr-review-<N>`), the local `pi` (`qwen4`) worker addresses every finding, the full verification gate re-runs, and the fix is committed + pushed — re-triggering CI and a fresh Neon review on the new SHA.
6. **Cap:** once `rounds > FACTORY_MAX_REVIEW_ROUNDS` without approval, the orchestrator comments that the max review rounds were reached, labels the linked issue `needs-human`, and stops.

Because the review gates auto-merge, when `FACTORY_REVIEW_ENABLED` is true the orchestrator does **not** call `gh pr merge --auto` immediately after `gh pr create`; it defers arming auto-merge until the isolated reviewer approves. Setting `FACTORY_REVIEW_ENABLED=false` restores the previous immediate auto-merge behavior.

### Review Loop Environment Variables

| Variable | Default | Purpose |
| :--- | :--- | :--- |
| `FACTORY_REVIEW_ENABLED` | `"true"` | Set `"false"`/`"0"` to bypass the review loop and merge immediately. |
| `FACTORY_REVIEW_MODEL` | `"gemini-4-neon-medium"` | Antigravity model used for the isolated reviewer (Gemini pool preferred). |
| `FACTORY_CLAUDE_REVIEW_MODEL` | `"claude-opus-5-5-medium"` | Claude fallback reviewer used when the Gemini quota pool is exhausted or in cooldown. |
| `FACTORY_BASALT_REVIEW_ENABLED` | `"true"` | Fall back to local Basalt (`BASALT_REVIEW_MODEL`) for PR reviews when both cloud quota pools are depleted. |
| `BASALT_REVIEW_MODEL` | `"deepseek-review"` | Basalt OpenAI-compatible `"model"` ID used for local PR reviews (workers always pass `BASALT_MODEL`, default `"qwen4"`). |

### Local Basalt Fallback Reviewer & Single-Model GPU Batching

When both Gemini and Claude cloud quota pools are below their safety floor (or in cooldown), the factory falls back to **local Basalt (`deepseek-review`)** via direct OpenAI-compatible HTTP `POST ${BASALT_OPENAI_BASE_URL}/chat/completions` with `"model": "deepseek-review"`.

Because Basalt keeps **one model loaded on the GPU at a time**, local fallback reviews use **single-model GPU batching** to avoid model thrashing:
1. **Drain `qwen4` first:** while any `qwen4` work is running or queued (`ready` issues, CI fixes, `DIRTY` conflict resolution, or deferred `REQUEST_CHANGES` fixes), Basalt stays on `qwen4` and defers local reviews.
2. **Switch to `deepseek-review`:** once the `qwen4` queue is empty and all `qwen4` workers are idle, Basalt switches to `deepseek-review` and reviews **all** pending CI-green PRs in one batch (recording `REQUEST_CHANGES` findings as deferred fixes instead of spawning `qwen4` mid-batch, and holding new `qwen4` ticks while `basalt-review` locks are active).
3. **Switch back to `qwen4`:** once all pending reviews finish, `qwen4` drains all accumulated `REQUEST_CHANGES` fixes (and any new issues) together in the next batch.

When cloud quota *is* available, cloud reviews do not touch Basalt's GPU and continue running in parallel with `qwen4` workers.
| `FACTORY_MAX_REVIEW_ROUNDS` | `"2"` | Max REQUEST_CHANGES fix rounds before escalating to `needs-human`. |
| `FACTORY_REVIEW_CONCURRENCY` | `"3"` | Max open PRs under review concurrently across all overlapping ticks (each guarded by its own `review`-tagged `pr-<N>.lock`; per-tick dispatch is capped by the live count). |
| `FACTORY_REVIEW_STATE_FILE` | `"/tmp/p4hub-pr-reviews.json"` | Per-PR round counters and approved/reviewed head SHAs. |

Related settings reused by the loop: `FACTORY_AGY_BIN`, `FACTORY_GEMINI_MIN_QUOTA_PCT`, `FACTORY_CLAUDE_MIN_QUOTA_PCT`, `FACTORY_GEMINI_COOLDOWN_SECONDS`, `FACTORY_GEMINI_COOLDOWN_FILE`, `FACTORY_CLAUDE_COOLDOWN_FILE`, `FACTORY_REVIEW_ESCALATE_MODEL`, `FACTORY_CLAUDE_ESCALATE_MODEL`, `FACTORY_AUTO_MERGE`, `BASALT_MODEL`.

---

## DIRTY PR Auto-Update & Conflict Resolution

Parallel factory PRs that touch overlapping files (`backend/src/api.rs`, `backend/src/mcp.rs`, `backend/src/p4/mod.rs`, `frontend/src/App.tsx`, …) routinely turn **`mergeStateStatus: DIRTY`** the moment a sibling PR merges into `main` — even when they were already `APPROVED`. Instead of leaving them stuck until a human rebases, `recover_dirty_prs()` in `scripts/factory.py` auto-updates them on every tick, concurrently with reviews and issue dispatch (parallelize-first: distinct PRs update in parallel, each guarded by its own `pr-<N>.lock`):

1. **Detection:** every open factory PR whose `mergeStateStatus` is `DIRTY` (or `mergeable == CONFLICTING`) is a candidate; the tick first fetches `origin/main` once and records its SHA.
2. **Bounded tracker:** attempts are tracked **per PR + origin/main SHA** in `FACTORY_CONFLICT_RECOVERY_STATE_FILE`, capped by `FACTORY_MAX_CONFLICT_ATTEMPTS` (default `2`), so a genuinely stuck conflict can never loop forever.
3. **Clean merge — zero LLM tokens:** the branch is checked out in a detached worktree (`git worktree add --detach`) and a plain `git merge --no-edit origin/main` is attempted first. When it merges cleanly and the full verification gate passes, `HEAD:<branch>` is pushed immediately — no worker, no tokens.
4. **Conflicted merge — worker resolution:** when git reports conflict markers, the conflicted file list (`git diff --diff-filter=U`) plus the merge diff context is sent to a conflict-resolution worker — local Basalt `pi` (`qwen4`) preferred, cloud burst when Basalt is offline, escalate-role cloud model as the final-attempt fallback — which must integrate BOTH sides (PR feature + latest `main`), pass the full verification gate (`cargo fmt --check` / `clippy` / `test`, `pnpm typecheck/test/build`, Python tests), after which the resolution is committed and pushed.
5. **Re-arm auto-merge:** once pushed, GitHub auto-merge (squash) is re-armed with the `in clean status` immediate-merge fallback, so approved PRs with green CI merge without human intervention.
6. **Exhaustion guard:** if conflicts survive `FACTORY_MAX_CONFLICT_ATTEMPTS`, the linked issue is labeled `needs-human` with a concise comment listing the conflicting files (the PR is commented too when there is no linked issue).

### Conflict Recovery Environment Variables

| Variable | Default | Purpose |
| :--- | :--- | :--- |
| `FACTORY_CONFLICT_RECOVERY` | `"true"` | Set `"false"`/`"0"` to disable DIRTY-PR auto-update entirely. |
| `FACTORY_MAX_CONFLICT_ATTEMPTS` | `"2"` | Max conflict-resolution attempts per PR + origin/main SHA before `needs-human`. |
| `FACTORY_CONFLICT_RECOVERY_STATE_FILE` | `"/tmp/p4hub-pr-conflicts.json"` | Bounded per-PR + main-SHA attempt tracker (cross-process locked read-modify-write). |
| `FACTORY_CONFLICT_DIFF_MAX_CHARS` | `"120000"` | Truncation cap for the merge diff context injected into the worker prompt. |

---

## Closed-Loop Review Distiller & Budgeted `docs/LESSONS_LEARNED.md`

The factory learns from its own review history so local `qwen4` (and cloud burst) workers stop repeating the same mistakes across PRs:

- **`docs/LESSONS_LEARNED.md`** is the factory's in-repo memory: concise sections (`Rust / Axum`, `React / TypeScript`, `Perforce / p4 -ztag`, `Shell / Docker`, `Factory`) with a **strict budget of <= 80 lines**, enforced both by a hygiene unit test in `scripts/test_factory.py` and by `enforce_lessons_budget()` in `scripts/factory.py`. `AGENTS.md` references it, and `lessons_prompt_block()` injects its contents (or an explicit read instruction when the file is unavailable) into **every** `pi` / `agy` worker prompt: issue dispatch (`build_prompt()`), CI auto-recovery (`build_recovery_prompt()`), and review-fix rounds (`build_review_fix_prompt()`). It is cheap to inject precisely because the budget caps it.
- **Trigger:** when a factory PR that previously received `REQUEST_CHANGES` reviews is finally `APPROVED` by the isolated reviewer, `review_single_pr()` — strictly *after* GitHub auto-merge has been armed — runs the optional Distiller (`distill_lessons_from_pr()`), guarded per PR by `rounds >= 1` and a `distilled_sha` marker in `FACTORY_REVIEW_STATE_FILE` so a PR is distilled at most once.
- **Distiller step:** the accumulated REQUEST_CHANGES findings (persisted as `last_findings` in the review state and appended round over round within an 8000-char cap, so an early round's architectural finding is never overwritten by a later minor nit) plus the current `docs/LESSONS_LEARNED.md` — read from a freshly fetched `origin/main:docs/LESSONS_LEARNED.md` (falling back to the local copy) so a stale checkout can never revert recently merged lessons — are sent to an **escalate-role** cloud model (`select_cloud_model("escalate")` — Gemini preferred, Claude fallback) via `agy --json-schema`, which must reply with strict JSON `{ "should_update": bool, "summary": str, "updated_markdown": str }`. One-off typos, PR-specific bugs, and rules already covered yield `should_update: false` (a clean no-op).
- **On `should_update: true`:** the returned markdown is deduped/compacted to stay strictly <= 80 lines (output that would drop a required section heading after truncation is rejected rather than opened as a CI-breaking PR), committed on a `factory/lessons-pr-<N>` branch, and opened as a small `docs: distill lessons from PR #<N>` PR that goes through normal CI + review + auto-merge like every other factory PR: `fetch_open_factory_prs()` also lists `factory/lessons-pr-<N>` branches, the isolated reviewer reviews them (against the distillation PR description, since they have no linked issue), and immediate auto-merge is armed only when `FACTORY_REVIEW_ENABLED=false` — exactly matching feature PRs. A lessons PR never distills itself.
- **Never blocks the feature PR:** distillation is best-effort — it runs after auto-merge is armed, quota/model/git/gh failures are logged and swallowed (quota errors still record the pool cooldown), and an exhausted quota or a crashed Distiller can never fail or delay the original feature PR.

### Distiller Environment Variables

| Variable | Default | Purpose |
| :--- | :--- | :--- |
| `FACTORY_DISTILL_LESSONS` | `"true"` | Set `"false"`/`"0"` to disable post-approval lesson distillation entirely. |
| `FACTORY_LESSONS_FILE` | `"<repo>/docs/LESSONS_LEARNED.md"` | Path of the budgeted lessons memory injected into worker prompts and updated by the Distiller. |
| `FACTORY_LESSONS_MAX_LINES` | `"80"` | Strict line budget for `docs/LESSONS_LEARNED.md` (enforced by the hygiene test and `enforce_lessons_budget()`). |

The Distiller reuses the existing escalate-role quota settings (`FACTORY_REVIEW_ESCALATE_MODEL` / `FACTORY_CLAUDE_ESCALATE_MODEL`, quota floors, cooldown files) — it never consumes a dedicated quota pool.

---

## Observability Boundary (OTel / Grafana / Loki)

We deliberately **do not build custom telemetry, metrics storage, or alerting UI inside `p4hub`** (neither in the Rust backend nor the React frontend, nor in the factory scripts). This is an explicit architectural decision to keep the codebase focused on its core value and to adopt boring, well-maintained infrastructure instead:

- **Traces & metrics:** p4hub services instrument with standard **OpenTelemetry (OTel)** SDKs and export via OTLP to an external collector.
- **Logs:** structured logs are shipped to **Loki** (e.g., via Promtail/Alloy); no custom log store or log viewer is built in-app.
- **Dashboards & alerts:** visualized and alerted on with off-the-shelf **Grafana** against OTel/Loki/Prometheus datasources; p4hub never embeds its own metrics dashboard or alerting UI.

Consequence for contributors and factory workers: any observability requirement (health visibility, latency metrics, alert rules) is satisfied by emitting OTel-compatible telemetry and configuring Grafana/Loki externally — never by adding in-house telemetry code.

---

## GitHub Issue Labels & Lifecycle

- `ready` — Approved for the orchestrator to pick up.
- `in-progress` — Currently assigned to an active worker worktree.
- `tier:local` *(default)* — Route to `pi` + Basalt `qwen4`.
- `tier:cloud` — Route directly to Antigravity (**Gemini Neon**) via `FACTORY_ESCALATE_CMD` (see [Phase 4 Hybrid Escalation Hook](#phase-4-hybrid-escalation-hook-factory_escalate_cmd)). If the hook is not configured, the orchestrator skips the issue with a log line.
- `burst-ok` — Allowed to overflow to the cloud burst pool (**Gemini Helium**, falling back to **Claude Sonnet**) if Basalt is saturated.
- `needs-human` — Applied automatically if a worker exhausts retries or hits an ambiguity, or if the dependency DAG scheduler detects a dependency cycle (see below).

---

## Dynamic Issue Dependency DAG Scheduler

Interdependent issues no longer need humans to manually hold back the `ready` label: an issue may be labeled `ready` immediately at creation time and the factory automatically holds it until its upstream work merges.

- **Dependency directives:** an issue body can declare upstreams with `Depends-On: #98` or `Blocked-By: #97, #98` (case-insensitive, comma-separated). Only references on directive lines count — stray `#123` mentions in prose are ignored, and self-references are dropped.
- **Frontier gating per tick:** on every dispatch tick the orchestrator builds the DAG over open `ready` issues (upstream states fetched concurrently), dispatches only the **unblocked frontier** (issues whose upstreams are all closed/merged) up to the normal Basalt + burst concurrency caps, and holds blocked issues with a clear log line — they keep `ready` and are re-evaluated on the very next tick, so an issue dispatches automatically once its upstream PR merges.
- **Cycle detection:** upstreams are resolved recursively (bounded by `FACTORY_DEP_MAX_RESOLVE`) and the DAG is verified acyclic each tick using Tarjan's strongly connected components algorithm, so every cycle member is deterministically reported regardless of traversal order. Issues on a dependency cycle can never unblock, so each cycle member gets an explanatory comment and the `needs-human` label — idempotently (issues already carrying `needs-human` are never re-commented) and only for allowlisted maintainers' issues (public-repo trust boundary: the factory never comments on or labels non-allowlisted issues). A human fixes the declarations (or closes/merges one issue) and removes the label to re-queue; a `ready` issue that merely depends on a cycle member stays held and dispatches automatically once the cycle is resolved.
- **Safe holds:** unfetchable or unknown upstreams are treated as still open, so an issue is never dispatched ahead of an unverifiable dependency. `FACTORY_DAG_ENABLED=false` disables the scheduler entirely.
- **Visualization:** `python3 scripts/factory.py --dag` renders the active DAG as ASCII + a Mermaid snippet, annotating each node as `ready`, `blocked` (with the upstreams it waits on), `in-progress`, `in-review` (open factory PR), `merged`, `cycle`, or `open`.

| Variable | Default | Purpose |
| :--- | :--- | :--- |
| `FACTORY_DAG_ENABLED` | `"true"` | Enable/disable the dependency DAG scheduler. |
| `FACTORY_DEP_MAX_RESOLVE` | `"100"` | Max upstream issue fetches per tick for recursive DAG resolution. |
| `FACTORY_DEP_FETCH_CONCURRENCY` | `"8"` | Concurrent upstream issue state fetches. |

---

## Configuration & Secrets (Varlock)

- [.env.schema](../.env.schema) is tracked in git and defines all non-sensitive defaults (`BASALT_OPENAI_BASE_URL`, `BASALT_ANTHROPIC_BASE_URL`, `BASALT_MODEL`, `BASALT_CONTEXT_LENGTH`, `BASALT_MAX_CONCURRENCY`) plus `@sensitive` secret declarations (`BASALT_API_KEY`).
- Defaults target local/LAN endpoints (LLM inference at `http://localhost:8080/v1`, p4hub API/MCP at `http://localhost:3001`). To use your own hosts (e.g. `http://<llm-host>:8080`), override the variables in a gitignored `.env.local` — never in `.env.schema`.
- Actual secret values are never committed to git.
- For **unattended local factory execution**, secrets must be accessible without interactive password prompts (e.g., macOS Keychain with "Always Allow" for Varlock's helper, a gitignored `.env.local` with `chmod 600`, or Google Cloud Secret Manager via a service account / ADC).

---

## Phased Rollout

1. **Phase 0 (Current):** DNS & inference-server setup (`<llm-host>`), Varlock setup, and factory architecture doc.
2. **Phase 1 — `p4hub` Foundation & Verification Gate:** Choose `p4hub` tech stack, scaffold repo, and establish the fast automated verification gate (`lint`, `typecheck`, `test`, `build`).
3. **Phase 2 — Single Local Worker:** Install `pi`, wire it to `<llm-host>` (via `.env.schema` defaults + `.env.local` overrides), and validate end-to-end execution on a real issue in a `git worktree`.
4. **Phase 3 — Lightweight Orchestrator:** Add the in-repo orchestrator to watch `ready` GitHub Issues, run up to 2 parallel `pi` workers, and open PRs via `gh`.
5. **Phase 4 — Hybrid Escalation & Burst:** Connect retry escalation to **Gemini Neon** and optional backlog bursting to **Gemini Helium**. Escalation is wired through the `FACTORY_ESCALATE_CMD` hook (disabled by default); observability stays outside the product via the OTel/Grafana/Loki boundary.
