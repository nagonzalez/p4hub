# AGENTS.md — p4hub Repository Standards

This file is an agent-agnostic guide for all AI coding assistants and autonomous factory workers operating in `nagonzalez/p4hub`.

## Project Vision

**p4hub** is a high-performance, visually appealing, self-hosted web application with REST/RPC API and MCP support for managing Perforce (Helix Core) environments at scale.
- **Deployment:** Self-hosted container/binary running close to Perforce (`p4d`) servers inside a LAN/VPC.
- **Perforce Interface:** Official `p4` CLI (`-ztag`/`-G` structured output) behind a clean `P4Client` interface, paired with a realistic mock/fixture provider for fast local and CI testing.
- **Initial Milestone (v0.1):** Server Health & Edge/Commit Topology Dashboard (+ API & MCP surface).

See [docs/SOFTWARE_FACTORY.md](docs/SOFTWARE_FACTORY.md) for the full software factory architecture and hybrid routing design.

---

## Git & Pull Request Rules (Mandatory)

- **Never commit or push directly to `main`.** `main` is protected by a GitHub ruleset.
- Always work on a dedicated feature branch (e.g., `feat/<topic>`, `fix/<topic>`, `docs/<topic>`, or `factory/issue-<N>`).
- Every change must land via a **GitHub Pull Request** and be **squash-merged** into `main`.
- Link PRs to their originating issue (`Closes #<N>`).
- Keep PRs small, focused, and easy for a human to review.

---

## Parallelize-First Factory Principle (Mandatory)

Every agent and factory component must design orchestration, reviews, verification, and issue batching to **maximize safe concurrency** — sequential-by-accident pipelines are a defect, not a default:

- **Run PR reviews concurrently with issue dispatch.** Reviewing open factory PRs (Gemini Neon review loop) must never block or serialize work on new `ready` issues; both progress on the same tick.
- **Fan out multi-server `p4` queries concurrently.** Any operation that queries multiple commit servers (REST, MCP, `CliP4Client`, orchestrator health probes) must issue the per-server queries in parallel, not sequentially.
- **Parallelize independent CI/verification steps.** Hygiene, backend checks (`fmt`/`clippy`/`test`), and frontend checks (`typecheck`/`test`/`build`) are independent and must run concurrently whenever the harness allows.
- **Structure issues into non-overlapping slices.** Epics must be decomposed so parallel workers touch disjoint files/areas, allowing multiple workers to run simultaneously without conflicts.
- **Never sacrifice correctness or isolation for throughput.** Respect hardware/quota concurrency caps (`BASALT_MAX_CONCURRENCY`, `FACTORY_BURST_CONCURRENCY`) and keep every worker in its own `git worktree` branch — parallelism never means sharing branches or exceeding capacity.

See [docs/SOFTWARE_FACTORY.md](docs/SOFTWARE_FACTORY.md) for the full Parallelism & Throughput design.

---

## Secrets, Privacy & Security Rules

- **Never commit secrets or local `.env` files** (`.env`, `.env.local`, `.env.*.local`).
- All configuration schema lives in [.env.schema](.env.schema) (managed by [Varlock](https://varlock.dev)). Non-sensitive defaults and safe secret references (`keychain(...)`, vault refs) belong in `.env.schema`; plaintext secret values never do.
- **Do not commit internal hardware identifiers, private host details, or personal credentials** to this public repository.
- **Public repo trust boundary:** Automated factory orchestrators must only act on issues authored by allowlisted maintainers (`nagonzalez`) with the `ready` label, and must ignore comments from non-allowlisted users.

---

## Observability Boundary

**Do not build custom telemetry, metrics storage, or alerting UI inside `p4hub`.**

- p4hub emits standard observability primitives only (structured logs and OpenTelemetry OTel spans/metrics from its services).
- Telemetry, logs, dashboards, and alerts integrate with off-the-shelf tools: **OpenTelemetry (OTel)**, **Grafana**, and **Loki**.
- No in-app analytics endpoints, home-grown metrics stores, or bespoke alerting UIs are acceptable; any observability requirement must be satisfied by configuring/exporting to OTel/Grafana/Loki instead.

---

## Tech Stack

- **Backend (`backend/`):** Rust (`axum`, `tokio`, `serde`) exposing REST API (`/api/v1/*`), JSON-RPC 2.0 MCP (`/mcp`), and `P4Client` trait (`mock` + official `p4 -ztag` CLI runner).
- **Frontend (`frontend/`):** TypeScript + React 19 + Vite + Tailwind CSS v4 (`pnpm`, `vitest`).
- **Worker Container (`factory/Dockerfile`):** `node:22-slim` + Rust (`cargo`, `clippy`, `rustfmt`) + `pnpm` + `pi`.

---

## `p4 -ztag` API & Parser Convention

All Perforce data in p4hub originates from the official `p4` CLI's structured `-ztag` output. Every agent adding a new Perforce-backed endpoint (REST, MCP, or dashboard surface) must follow these mandatory conventions:

- **Mirror the complete real field set.** New `p4` CLI-backed endpoints must mirror all fields reported by the real `p4 -ztag <cmd>` for that object — exact field semantics and optional fields included (fields that appear only under some conditions, e.g. `ReplicatingFrom` on replicating servers, `StreamDepth` on stream depots). The typed shape must stay in lockstep across all four layers: `backend/src/p4/mod.rs` (`P4Client` trait + serde models), `CliP4Client` (`backend/src/p4/cli.rs` record mappers), `MockP4Client` (`backend/src/p4/mock.rs` realistic fixtures), and `frontend/src/types.ts`.
- **Use the holistic parser.** Always route `p4 -ztag` output through the single `parse_ztag()` parser in `backend/src/p4/cli.rs`, which turns `... key value` records into typed data and tolerates blank lines inside multiline fields (such as `desc`). Never hand-roll per-command line splitting or ad-hoc parsing of raw `p4` output.
- **Cover with realistic fixtures.** Unit tests in `backend/src/p4/cli.rs` must always include realistic `p4 -ztag` output fixtures shaped like verbatim server output, exercising fully populated records as well as records with missing or optional fields.

---

## Lessons Learned (Closed-Loop, Mandatory)

- [docs/LESSONS_LEARNED.md](docs/LESSONS_LEARNED.md) captures the recurring, generalizable pitfalls of this repository. **Read it before starting work and apply every lesson in it** — `scripts/factory.py` injects its contents into every `pi` / `agy` worker prompt automatically.
- The file has a strict budget of **<= 80 lines** (enforced by a hygiene test in `scripts/test_factory.py`). The factory Distiller folds `REQUEST_CHANGES -> APPROVED` review findings back into it on `factory/lessons-pr-<N>` branches; when adding lessons manually, dedupe and compact rather than appending unbounded prose.

---

## Multi-Commit-Server-First Convention (Mandatory)

p4hub is designed for **multiple commit servers** from day one. Every human contributor and AI factory worker must design all backend endpoints, MCP tools, and UI views so that multiple commit servers are a first-class requirement, never an afterthought:

- **Backend & MCP — carry the origin server.** Every Perforce entity returned by `P4Client` (depots, streams, changelists, servers, and any future entity) must include its originating `commitServer` identifier (the `ServerID` / commit server name), and `CliP4Client` must query across **all** configured commit servers (comma-separated `P4PORT`) rather than only the first server.
- **Filtering — everywhere.** List endpoints and MCP tools must accept an optional `commitServer` filter supporting one or comma-separated commit server IDs.
- **UI — show and filter by commit server.** Every list/explorer view (Topology, Depots & Streams, Changelists, and all future views) must display which commit server each item belongs to and provide a dynamic commit-server filter control so admins can focus on one, several, or all commit servers.

---

## UI Information Architecture (Mandatory)

**API & MCP = 100% `p4` CLI coverage; UI = curated operator workflows.** The REST API and MCP surface must keep pace with full `p4` CLI coverage, while the web UI deliberately surfaces only the workflows operators actually need — the two surfaces grow independently.

- **Never add new top-level header tabs.** The app shell is a collapsible 5-workspace left sidebar plus a global top bar (see `frontend/src/App.tsx`); flat tab bars do not scale as API & MCP coverage grows.
- **Register every new UI view.** Any new UI view must register into one of the five domain workspaces (Topology, Code & Storage, Identity & Access, Config & Automation, Operations) in the single-source-of-truth registry [frontend/src/navigation.ts](frontend/src/navigation.ts) — with `id`, `label`, `workspace`, `description`, Command Palette `keywords` (including `p4` command terms), and `icon` — or remain API/MCP-only when explicitly requested.
- **Respect the global scope.** New views must consume the global commit-server scope (`useCommitServerScope`) and their `?view=` / `?commitServer=` URL state so navigation, refresh, and shared links preserve context.
- **Default building block for long-tail read-only `p4` views: `InspectorTable`.** New read-only list views (e.g. `counters`, `keys`, `dbstat`, `lockstat`, `diskspace`, `journals`, `branches`, `labels`, `property -l`, `reviews`) must render through the reusable, strictly typed `InspectorTable<T>` in [frontend/src/InspectorTable.tsx](frontend/src/InspectorTable.tsx) with declarative column definitions (`key`, `label`, `sortable`, `align`, `mono`, optional `render`/`value`) instead of duplicating table boilerplate. It provides the built-in client-side search, asc/desc column sorting, compact-row density, automatic commit-server attribution pills, loading skeleton, empty state, `super`/`admin` permission-error banner, and one-click Export JSON/CSV of the filtered rows. See `GroupsView.tsx` and `UpgradesView.tsx` for the reference wiring; do not hand-roll a new table unless the view genuinely needs interactions `InspectorTable` does not cover.

---

## Verification Gate

Before opening or updating a PR, every change must pass the repository's verification checks (and GitHub Actions CI on `ubuntu-latest`):
1. **Hygiene:** No tracked `.env` / `.env.local` files; `.env.schema` present; `PYTHONDONTWRITEBYTECODE=1 python3 -m py_compile scripts/*.py`.
2. **Backend (`backend/`):** `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test`.
3. **Frontend (`frontend/`):** `pnpm run typecheck`, `pnpm run test`, `pnpm run build`.

---

## Key Files

- [docs/SOFTWARE_FACTORY.md](docs/SOFTWARE_FACTORY.md) — Factory architecture, hybrid Basalt + Antigravity routing, and phased rollout
- [.env.schema](.env.schema) — Varlock configuration schema (Basalt endpoints, concurrency cap, secret refs)
- [.github/workflows/ci.yml](.github/workflows/ci.yml) — GitHub Actions CI verification gate
- [factory/Dockerfile](factory/Dockerfile) & [factory/models.json](factory/models.json) — Containerized `pi` worker image
- [scripts/factory.py](scripts/factory.py) — Lightweight issue-to-PR orchestrator
- [frontend/src/navigation.ts](frontend/src/navigation.ts) — Single-source-of-truth UI navigation registry (5 workspaces, 12 views, Command Palette keywords)
- [frontend/src/InspectorTable.tsx](frontend/src/InspectorTable.tsx) — Reusable schema-driven `InspectorTable<T>` (search, sorting, export, empty/error states) for long-tail read-only `p4` views
- [docs/LESSONS_LEARNED.md](docs/LESSONS_LEARNED.md) — Budgeted (<= 80 lines) closed-loop lessons memory injected into every worker prompt
