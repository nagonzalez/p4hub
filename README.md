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

The service listens on [http://localhost:3001](http://localhost:3001) and includes a Docker healthcheck against `/api/v1/health`. By default it runs with `P4HUB_PROVIDER=mock` (no live Perforce server required). To talk to real Helix Core servers, set the environment before starting (e.g. in a `.env` file next to `docker-compose.yml`):

```bash
P4HUB_PROVIDER=cli P4PORT=1666:root docker compose up -d --build
```

## Development & Software Factory

`p4hub` is built with a lightweight "software factory": well-scoped GitHub Issues are implemented by autonomous coding agents, verified, and proposed as pull requests.

- **[AGENTS.md](AGENTS.md)** — repository standards, security rules, and the verification gate for all contributors (human or agent).
- **[docs/SOFTWARE_FACTORY.md](docs/SOFTWARE_FACTORY.md)** — full architecture of the hybrid factory (local Basalt inference plus cloud escalation) and phased rollout plan.

All changes — from humans and agents alike — land exclusively through **GitHub Pull Requests** that are **squash-merged** into `main`. Direct commits or pushes to `main` are never allowed.

## License

See [LICENSE](LICENSE) for details.