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
