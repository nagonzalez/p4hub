# p4hub

**Perforce management, simplified.**

`p4hub` is a high-performance, self-hosted web application for managing Perforce (Helix Core) environments at scale. It exposes both a REST/RPC API and an [MCP](https://modelcontextprotocol.io)-compatible surface, so humans, scripts, and AI agents can all talk to your Helix Core estate through a single, clean interface.

Designed to run close to your `p4d` servers inside a LAN or VPC, `p4hub` wraps the official `p4` CLI behind a well-typed `P4Client` interface — with a realistic mock/fixture provider so local development and CI run fast without a live Perforce server.

## Planned v0.1 Capabilities

The initial milestone (v0.1) focuses on visibility and a solid foundation:

- **Server Health & Edge/Commit Topology Dashboard** — at-a-glance health for your Perforce servers, including edge/commit topology across multi-commit environments with several independent commit servers.
- **Official `p4` CLI integration** — structured `-ztag` / `-G` output parsed behind a clean client interface, paired with a mock provider for fast local and CI testing.
- **API & MCP surface** — every capability exposed via REST/RPC API and MCP, ready for automation and agent workflows from day one.

## Self-Hosted Deployment

`p4hub` ships a production-ready multi-stage `Dockerfile` (React frontend build, Rust release backend, slim Debian runtime) plus a `docker-compose.yml` for quick deployment:

```bash
docker compose up -d --build
```

The service listens on [http://localhost:3001](http://localhost:3001) and includes a Docker healthcheck against `/api/v1/health`. By default it runs with `P4HUB_PROVIDER=mock` (no live Perforce server required).

### Connecting to live Helix Core servers

To talk to real `p4d` servers, switch the provider to `cli` and supply the connection details (e.g. in a `.env` file next to `docker-compose.yml`, or inline):

```bash
P4HUB_PROVIDER=cli P4PORT=1666:root P4USER=p4admin docker compose up -d --build
```

- `P4PORT` — one or more comma-separated server addresses (e.g. `1666:root,1667:edge`). p4hub discovers the commit/edge topology by running `p4 -ztag servers` against each port, falling back to `p4 -ztag info` when the servers list is unavailable.
- `P4USER` — optional Perforce user passed to the CLI (`p4 -u`).
- `P4_BIN` — optional path to the `p4` binary inside the container (defaults to `p4` on `PATH`).

The runtime image ships the official `p4` CLI (Helix Core 2026.2) on `PATH`, so `P4HUB_PROVIDER=cli` works out of the box — no host binary mounting or baking required. To run p4hub against a specific different `p4` build instead, place it at `./p4` in the repository root and build with the `P4_RUNTIME=runtime-p4` stage selector, which overrides the baked-in CLI (the binary must match the image architecture):

```bash
cp "$(command -v p4)" p4
docker build --build-arg P4_RUNTIME=runtime-p4 -t p4hub:latest .
```

(`docker-compose.yml` exposes the same selector under `build.args`.)

### Query caching (Valkey default, in-process moka fallback)

Expensive `p4 -ztag` queries across multiple commit servers are cached to keep the UI and MCP surface responsive. `docker compose up` starts a lightweight **Valkey** service (`valkey/valkey:8-alpine`, running ephemeral with `--save "" --appendonly no`) and wires p4hub to it (`P4HUB_CACHE_BACKEND=valkey`, `VALKEY_URL=redis://valkey:6379`). Cached endpoints respond with:

- `X-Cache: HIT | MISS | BYPASS` — `BYPASS` when the request carries `?refresh=true` (which skips the cached read but still refreshes the stored entry).
- `X-Cache-Backend: valkey | moka` — the backend that served the request.

The active backend and per-endpoint TTLs are also reported by `GET /api/v1/health`.

Tunable per-endpoint TTLs (seconds; `0` disables caching for that endpoint):

| Variable | Default |
| --- | --- |
| `P4HUB_CACHE_TTL_TOPOLOGY_SECS` | `30` |
| `P4HUB_CACHE_TTL_DEPOTS_SECS` | `60` |
| `P4HUB_CACHE_TTL_STREAMS_SECS` | `30` |
| `P4HUB_CACHE_TTL_CHANGES_SECS` | `10` |
| `P4HUB_CACHE_TTL_TRIGGERS_SECS` | `30` |
| `P4HUB_CACHE_TTL_TYPEMAP_SECS` | `30` |
| `P4HUB_CACHE_TTL_USERS_SECS` | `300` |
| `P4HUB_CACHE_TTL_CLIENTS_SECS` | `300` |
| `P4HUB_CACHE_TTL_GROUPS_SECS` | `300` |
| `P4HUB_CACHE_TTL_UPGRADES_SECS` | `300` |

**Don't want to run Valkey?** Switch to the zero-dependency in-process `moka` cache — no external services required:

```bash
# .env next to docker-compose.yml
P4HUB_CACHE_BACKEND=moka

# docker-compose.yml wires p4hub to the valkey service via `depends_on`, so
# start p4hub without it:
docker compose up --no-deps p4hub
```

The `moka` backend is a full drop-in: same TTLs, same `X-Cache` headers (`X-Cache-Backend: moka`), and it coalesces concurrent identical requests so a thundering herd of UI/MCP polls triggers only one `p4` command per cache key. If Valkey is ever unreachable (at startup or at runtime), p4hub logs a warning and gracefully degrades to the in-process `moka` fallback instead of crashing.

### Platform support (amd64 + arm64)

Both `linux/amd64` and `linux/arm64` are supported. The image auto-detects the build platform (native `docker build`/`docker compose up --build` on either architecture just works) and installs the matching official `p4` CLI from Perforce's per-architecture binary distribution, verified against the release's published `SHA256SUMS`.

For cross-architecture builds or when the builder's detected architecture differs from the intended target, override it from a config file (`.env` / `.env.local` next to `docker-compose.yml`, which Docker Compose interpolates into `build.args`) or via `--build-arg`:

```bash
# .env — bake the arm64 p4 CLI into the image
P4_CLI_ARCH=arm64

# or build directly for a specific platform
docker build --platform linux/arm64 -t p4hub:latest .
```

### Live p4d sandbox (PoC)

A one-command sandbox stack runs p4hub against a live, license-free `p4d` commit server seeded from the Perforce **Sample Depot**:

```bash
docker compose -f docker-compose.yml -f docker-compose.sandbox.yml up -d --build
./p4-sandbox/smoke-test.sh
```

The overlay (`docker-compose.sandbox.yml`) brings up:

- **`p4-commit-01`** — a license-free `p4d` 2026.2 commit server on port `1666` (built from `p4-sandbox/Dockerfile.p4d`), seeded from the Perforce Sample Depot with `bruno` as the `super` user (no password required). Depot data persists in the `p4-commit-01-data` volume. The sandbox image supports `linux/amd64` and `linux/arm64` (arm64 installs `p4d`/`p4` from Perforce's official binary distribution, since the Perforce APT repository is amd64-only).
- **`p4-sandbox-trim`** — a one-shot job that trims the Sample Depot to the Helix Core free-tier budgets (`<= 5` users, `<= 20` clients) while keeping `bruno` super.
- **`p4hub`** — switched to `P4HUB_PROVIDER=cli` with `P4PORT=p4-commit-01:1666` and `P4USER=bruno`; it starts only after the server is healthy and the depot has been trimmed.

First boot takes a minute or two (checkpoint restore + schema upgrade). `./p4-sandbox/smoke-test.sh` then verifies the stack end to end: user/client budgets, `bruno` super access, `provider: "cli"` health, and live `topology`/`depots`/`streams` API data. It needs the `p4` CLI and `curl` on the host (override locations with `P4_BIN` / `P4HUB_URL` / `P4PORT`).

Tear down with `docker compose -f docker-compose.yml -f docker-compose.sandbox.yml down` (add `-v` to also delete the persisted depot).

## Local Configuration

Default configuration values live in [`.env.schema`](.env.schema) using generic `localhost` endpoints so you can prototype out of the box. To override hostnames or supply secrets for local or LAN prototyping, create a gitignored `.env.local` in the repository root:

```bash
# .env.local (gitignored)
BASALT_OPENAI_BASE_URL=http://your-host.local:8080/v1
BASALT_API_KEY=your-api-key
P4HUB_PUBLIC_URL=http://your-host.local:3001
```

`.env.local` is never committed to git. You can also symlink it to a local secrets file (for example `~/.config/p4hub/secrets.env`) or populate secrets via a vault backend.

## Development & Software Factory

`p4hub` is built with a lightweight "software factory": well-scoped GitHub Issues are implemented by autonomous coding agents, verified, and proposed as pull requests.

- **[AGENTS.md](AGENTS.md)** — repository standards, security rules, and the verification gate for all contributors (human or agent).
- **[docs/SOFTWARE_FACTORY.md](docs/SOFTWARE_FACTORY.md)** — full architecture of the hybrid factory (local Basalt inference plus cloud escalation) and phased rollout plan.

All changes — from humans and agents alike — land exclusively through **GitHub Pull Requests** that are **squash-merged** into `main`. Direct commits or pushes to `main` are never allowed.

## License

See [LICENSE](LICENSE) for details.