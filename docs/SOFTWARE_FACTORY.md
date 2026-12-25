# p4hub Software Factory Architecture

This document describes the lightweight, hybrid **software factory** for building and maintaining **p4hub** — a high-performance, modern web application with API and MCP support for managing Perforce environments at scale.

## Goals

- **Hands-off execution:** File a well-scoped GitHub Issue, apply the `ready` label, and let the factory implement, verify, and open a PR without manual babysitting.
- **Zero-cost local execution by default:** Run day-to-day coding tasks on a local inference server running Basalt (`qwen4`, 131k context, 2 concurrent slots).
- **Cloud reasoning when it counts:** Use Google AI Pro / Antigravity (**Gemini Neon** and **Gemini Helium**) for architecture, planning, hard escalations, and optional burst capacity.
- **Learn as we go:** Start with a small, transparent, in-repo orchestrator and open-source tools so every step is easy to inspect and debug.

---

## System Architecture

```text
  [1. GitHub Issues]          (Task Queue + routing labels)
         │
         ▼
  [2. Lightweight Orchestrator]  (Enforces BASALT_MAX_CONCURRENCY=2, handles retries & routing)
         │
         ├──► [3. Git Worktree #1] ──► [4. pi Worker + varlock run] ──► Basalt (qwen4 @ basalt.noeg.ai)
         │                                       │
         │                                       ▼
         │                                [5. Verification Gate]  (lint, types, tests, build)
         │                                       │  (fail → feed errors back to worker, up to N retries)
         │                                       ▼  (pass)
         │                                [6. GitHub PR] ──► Human review & merge
         │
         ├──► [3. Git Worktree #2] ──► (second parallel local worker)
         │
         └──► [Cloud Escalation / Burst] ──► Antigravity (Gemini Neon / Gemini Helium)
```

### Core Components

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
   - Configured against `http://basalt.noeg.ai:8080/v1` (OpenAI-compatible) or `http://basalt.noeg.ai:8080` (Anthropic-compatible) using `qwen4` (`131072` context).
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
   - All PRs are **squash-merged** into `main` to keep history clean and linear. Human review & merge is required to start; automated reviewer-agent passes can be added later.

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
| **Architect, Planner & Reviewer** | Antigravity (App / `agy` CLI) | **Gemini Neon** | System design, decomposing epics into small issues, hard debugging, PR reviews |
| **Default Execution Workers** (max 2 parallel) | `pi` + `varlock run` | **Basalt `qwen4`** | Well-scoped features, tests, refactors, docs, and test-fix retry loops |
| **Escalation** | Antigravity (`agy` CLI / App) | **Gemini Neon** | Issues labeled `tier:cloud`, or local workers that fail verification after max retries |
| **Optional Burst** | Antigravity (`agy` CLI / App) | **Gemini Helium** | Issues labeled `burst-ok` when both Basalt slots (`2/2`) are busy and Google AI Pro quota has headroom |

---

## GitHub Issue Labels & Lifecycle

- `ready` — Approved for the orchestrator to pick up.
- `in-progress` — Currently assigned to an active worker worktree.
- `tier:local` *(default)* — Route to `pi` + Basalt `qwen4`.
- `tier:cloud` — Route directly to Antigravity (**Gemini Neon**).
- `burst-ok` — Allowed to overflow to **Gemini Helium** if Basalt is saturated.
- `needs-human` — Applied automatically if a worker exhausts retries or hits an ambiguity.

---

## Configuration & Secrets (Varlock)

- [.env.schema](../.env.schema) is tracked in git and defines all non-sensitive defaults (`BASALT_OPENAI_BASE_URL`, `BASALT_ANTHROPIC_BASE_URL`, `BASALT_MODEL`, `BASALT_CONTEXT_LENGTH`, `BASALT_MAX_CONCURRENCY`) plus `@sensitive` secret declarations (`BASALT_API_KEY`).
- Actual secret values are never committed to git.
- For **unattended local factory execution**, secrets must be accessible without interactive password prompts (e.g., macOS Keychain with "Always Allow" for Varlock's helper, a gitignored `.env.local` with `chmod 600`, or Google Cloud Secret Manager via a service account / ADC).

---

## Phased Rollout

1. **Phase 0 (Current):** DNS (`basalt.noeg.ai`), Varlock setup, and factory architecture doc.
2. **Phase 1 — `p4hub` Foundation & Verification Gate:** Choose `p4hub` tech stack, scaffold repo, and establish the fast automated verification gate (`lint`, `typecheck`, `test`, `build`).
3. **Phase 2 — Single Local Worker:** Install `pi`, wire it to `basalt.noeg.ai`, and validate end-to-end execution on a real issue in a `git worktree`.
4. **Phase 3 — Lightweight Orchestrator:** Add the in-repo orchestrator to watch `ready` GitHub Issues, run up to 2 parallel `pi` workers, and open PRs via `gh`.
5. **Phase 4 — Hybrid Escalation & Burst:** Connect retry escalation to **Gemini Neon** and optional backlog bursting to **Gemini Helium**.
