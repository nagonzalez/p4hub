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

The runtime image does not ship the `p4` CLI. Make it available to the container in one of two ways:

1. **Mount the host binary** (recommended) — uncomment the `volumes` entry in `docker-compose.yml` (or run with `-v "$(command -v p4):/usr/local/bin/p4:ro"`):

   ```yaml
   volumes:
     - /usr/local/bin/p4:/usr/local/bin/p4:ro
   ```

2. **Bake it into the image** — copy the binary to `./p4` in the repository root and build with the `P4_RUNTIME=runtime-p4` stage selector:

   ```bash
   cp "$(command -v p4)" p4
   docker build --build-arg P4_RUNTIME=runtime-p4 -t p4hub:latest .
   ```

   (`docker-compose.yml` exposes the same selector under `build.args`.)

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