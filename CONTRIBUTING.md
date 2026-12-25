# Contributing to p4hub

Thank you for contributing to **p4hub**! This guide covers local setup, verification, and pull request rules for both human and AI contributors.

Before opening a PR, please read:

- **[AGENTS.md](AGENTS.md)** — mandatory repository standards, secrets/privacy rules, observability boundary, and verification gate.
- **[docs/SOFTWARE_FACTORY.md](docs/SOFTWARE_FACTORY.md)** — architecture and routing for the autonomous issue-to-PR software factory.

---

## Local Setup

### Prerequisites

- **Docker** (with Docker Compose v2) for containerized runs
- **Rust** (stable toolchain with `rustfmt` and `clippy`) for the backend
- **Node.js 22** and **pnpm** (via `corepack enable`, pinned to `pnpm@10.11.0`) for the frontend
- **Python 3** (for checking helper scripts in `scripts/`)
- *(Optional)* Official **`p4` CLI** if connecting to live Helix Core (`p4d`) servers

### Option 1: Docker Compose (Quickest)

Build and start the full stack (React frontend + Rust backend) using the built-in mock provider:

```bash
docker compose up -d --build
```

The application is served at [http://localhost:3001](http://localhost:3001) with a health check at `/api/v1/health`.

To connect to live Perforce servers instead of mock data, set `P4HUB_PROVIDER=cli` along with `P4PORT` (comma-separated addresses) and optional `P4USER` / `P4_BIN`:

```bash
P4HUB_PROVIDER=cli P4PORT=1666:root P4USER=p4admin docker compose up -d --build
```

You must also provide the `p4` binary to the container (either by uncommenting the `volumes` mount in [docker-compose.yml](docker-compose.yml) or by placing `./p4` in the repo root and building with `P4_RUNTIME=runtime-p4`). See [README.md](README.md) for details.

### Option 2: Rust Backend (Local Dev)

```bash
cd backend
cargo run
```

By default, the backend listens on `http://0.0.0.0:3001` with `P4HUB_PROVIDER=mock`. Key environment variables:

| Variable | Default | Description |
| --- | --- | --- |
| `P4HUB_PROVIDER` | `mock` | `mock` (fixture provider) or `cli` (official `p4 -ztag` runner) |
| `P4HUB_PORT` | `3001` | TCP port the server binds to |
| `P4HUB_STATIC_DIR` | *(unset)* | Optional path to serve built frontend assets |
| `P4PORT` | *(unset)* | One or more comma-separated Perforce server addresses (for `cli`) |
| `P4USER` | *(unset)* | Optional Perforce user passed via `p4 -u` (for `cli`) |
| `P4_BIN` | `p4` | Optional path to the `p4` executable (for `cli`) |

### Option 3: React Frontend (Local Dev)

With the backend running on port `3001`, start the Vite dev server in a separate terminal:

```bash
cd frontend
corepack enable
pnpm install
pnpm run dev
```

The frontend runs at [http://localhost:5173](http://localhost:5173) and proxies `/api` and `/mcp` requests to `http://localhost:3001` (configured in [frontend/vite.config.ts](frontend/vite.config.ts)).

---

## Verification Gate

Every PR must pass the same checks run by GitHub Actions CI ([.github/workflows/ci.yml](.github/workflows/ci.yml)):

1. **Hygiene & Scripts** (from the repo root):
   - Ensure no local `.env`, `.env.local`, or `.env.*.local` files are tracked in git.
   - Ensure [.env.schema](.env.schema) is present.
   - Syntax-check Python scripts:
     ```bash
     PYTHONDONTWRITEBYTECODE=1 python3 -m py_compile scripts/*.py
     ```

2. **Backend (`backend/`)**:
   ```bash
   cd backend
   cargo fmt --check
   cargo clippy --all-targets -- -D warnings
   cargo test
   ```

3. **Frontend (`frontend/`)**:
   ```bash
   cd frontend
   pnpm run typecheck
   pnpm run test
   pnpm run build
   ```

---

## Pull Request & Merge Rules

- **Never commit or push directly to `main`.** `main` is protected by a GitHub ruleset.
- **Work on a dedicated branch**, e.g. `feat/<topic>`, `fix/<topic>`, `docs/<topic>`, or `factory/issue-<N>`.
- **Open a Pull Request** targeting `main` and link it to its originating issue (e.g. `Closes #<N>`).
- **Squash-merge only.** All PRs are squash-merged into `main`.
- **Keep PRs small and focused** so they are easy for a human maintainer to review.
- **Respect repository boundaries:**
  - Never commit secrets, plaintext credentials, or internal/private host details (see [.env.schema](.env.schema) and [AGENTS.md](AGENTS.md)).
  - Do not add custom telemetry, metrics storage, or alerting UIs inside `p4hub`; emit standard structured logs and OpenTelemetry primitives only (see the Observability Boundary in [AGENTS.md](AGENTS.md)).

---

## AI Contributors & Software Factory

AI coding assistants and autonomous factory workers are welcome when they follow the exact same standards as human contributors:

- Follow all rules in **[AGENTS.md](AGENTS.md)**, including the verification gate and scope limits.
- Read **[docs/SOFTWARE_FACTORY.md](docs/SOFTWARE_FACTORY.md)** to understand how issues are triaged, routed, implemented in isolated worker runs, and opened as PRs.
- **Public repo trust boundary:** Automated factory orchestrators only act on issues authored by allowlisted maintainers (`nagonzalez`) with the `ready` label, and ignore comments from non-allowlisted users.
