# syntax=docker/dockerfile:1

# Runtime stage selector:
#   runtime    — default image; installs the official p4 CLI (Helix Core
#                2026.2) on PATH so P4HUB_PROVIDER=cli works out of the box
#   runtime-p4 — runtime plus a host p4 binary from the build context (./p4)
#                overriding the baked-in CLI (see README.md for details)
ARG P4_RUNTIME=runtime

# ---------------------------------------------------------------------------
# Stage 1 — frontend build (Vite + Tailwind CSS via pnpm)
# ---------------------------------------------------------------------------
FROM node:22-slim AS frontend-build

RUN corepack enable

WORKDIR /frontend

# Install dependencies first to leverage Docker layer caching.
COPY frontend/package.json frontend/pnpm-lock.yaml frontend/pnpm-workspace.yaml ./
RUN pnpm install --frozen-lockfile

COPY frontend/ ./
RUN pnpm run build

# ---------------------------------------------------------------------------
# Stage 2 — backend build (Rust release binary)
# ---------------------------------------------------------------------------
FROM rust:1-slim AS backend-build

WORKDIR /backend

# Install dependencies first to leverage Docker layer caching.
COPY backend/Cargo.toml backend/Cargo.lock ./
RUN mkdir src && echo "fn main() {}" > src/main.rs \
  && cargo build --release \
  && rm -rf src

COPY backend/ ./
# Force a rebuild of the real crate (touch main.rs so cargo notices changes).
RUN touch src/main.rs && cargo build --release

# ---------------------------------------------------------------------------
# Stage 3 — runtime image
# ---------------------------------------------------------------------------
FROM debian:bookworm-slim AS runtime

# Official Perforce p4 CLI on PATH so P4HUB_PROVIDER=cli works without host
# binary mounts (issue #48). Installed from the pinned official Perforce
# package-repository .deb — the same 2026.2 release as the p4-sandbox p4d
# server; bump P4_CLI_DEB_VERSION when the pool refreshes (current release:
# https://help.perforce.com/helix-core/release-notes/current/relnotes.txt).
# Extracting the deb with dpkg-deb avoids adding the Perforce apt repo/GPG
# key and keeps the image build reproducible.
ARG P4_CLI_DEB_VERSION=2026.2-3151160~noble

RUN apt-get update \
  && apt-get install -y --no-install-recommends \
    ca-certificates \
    curl \
  && rm -rf /var/lib/apt/lists/* \
  && curl -fsSL -o /tmp/p4-cli.deb \
    "https://package.perforce.com/apt/ubuntu/pool/release/p/perforce/p4-cli-base_${P4_CLI_DEB_VERSION}_amd64.deb" \
  && dpkg-deb -x /tmp/p4-cli.deb /tmp/p4-cli \
  && install -m 0755 /tmp/p4-cli/opt/perforce/bin/p4 /usr/local/bin/p4 \
  && rm -rf /tmp/p4-cli.deb /tmp/p4-cli \
  && p4 -V

COPY --from=backend-build /backend/target/release/p4hub-server /usr/local/bin/p4hub-server
COPY --from=frontend-build /frontend/dist /srv/www

ENV P4HUB_STATIC_DIR=/srv/www \
    P4HUB_PORT=3001 \
    P4HUB_PROVIDER=mock

EXPOSE 3001

HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
  CMD curl -fsS http://localhost:3001/api/v1/health || exit 1

CMD ["/usr/local/bin/p4hub-server"]

# ---------------------------------------------------------------------------
# Stage 4 — optional runtime-p4 override (custom p4 binary)
#
# The default runtime stage already installs the official p4 CLI (2026.2), so
# P4HUB_PROVIDER=cli needs no extra build args. Use this stage only to
# override the baked-in CLI with a specific p4 binary from the build context
# (e.g. to run against a different p4 version):
#
#   cp "$(command -v p4)" p4
#   docker build --build-arg P4_RUNTIME=runtime-p4 .
# ---------------------------------------------------------------------------
FROM runtime AS runtime-p4
COPY p4 /usr/local/bin/p4
RUN chmod 0755 /usr/local/bin/p4

FROM ${P4_RUNTIME} AS p4hub-runtime
