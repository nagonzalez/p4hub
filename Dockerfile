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
FROM rust:1-slim-bookworm AS backend-build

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
# binary mounts (issue #48). Architecture-aware for amd64 + arm64 support
# (issue #59): Perforce publishes p4 for both Linux architectures under
#   https://ftp.perforce.com/perforce/<release>/bin.linux26x86_64/
#   https://ftp.perforce.com/perforce/<release>/bin.linux26aarch64/
# The target architecture is auto-detected from the build platform
# (uname -m); P4_CLI_ARCH overrides it (config-file overridable via
# docker-compose.yml build.args / .env) for cases where the builder's
# uname does not match the intended target. The download is verified
# against the release's published SHA256SUMS to keep the build
# reproducible. Bump P4_CLI_RELEASE when the release pool refreshes
# (current release: https://help.perforce.com/helix-core/release-notes/current/relnotes.txt).
ARG P4_CLI_RELEASE=r26.2
# Target architecture override: "amd64"/"x86_64" or "arm64"/"aarch64".
# Leave empty to auto-detect from the build platform.
ARG P4_CLI_ARCH=

RUN set -eux; \
    apt-get update; \
    apt-get install -y --no-install-recommends \
      ca-certificates \
      curl; \
    rm -rf /var/lib/apt/lists/*; \
    arch="${P4_CLI_ARCH:-$(uname -m)}"; \
    case "${arch}" in \
      amd64|x86_64)  perforce_arch=x86_64 ;; \
      arm64|aarch64) perforce_arch=aarch64 ;; \
      *) echo "ERROR: unsupported architecture '${arch}' (supported: amd64, arm64)" >&2; exit 1 ;; \
    esac; \
    base_url="https://ftp.perforce.com/perforce/${P4_CLI_RELEASE}/bin.linux26${perforce_arch}"; \
    curl -fsSL -o /tmp/p4 "${base_url}/p4"; \
    curl -fsSL -o /tmp/SHA256SUMS "${base_url}/SHA256SUMS"; \
    (cd /tmp && grep -E '^[0-9a-f]{64} +\*?p4$' SHA256SUMS > p4.sha256 \
      && test -s p4.sha256 \
      && sha256sum -c --quiet p4.sha256 \
      && rm -f p4.sha256); \
    install -m 0755 /tmp/p4 /usr/local/bin/p4; \
    rm -f /tmp/p4 /tmp/SHA256SUMS; \
    p4 -V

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
# (e.g. to run against a different p4 version). Note the copied binary must
# match the image architecture (amd64 or arm64 — issue #59):
#
#   cp "$(command -v p4)" p4
#   docker build --build-arg P4_RUNTIME=runtime-p4 .
# ---------------------------------------------------------------------------
FROM runtime AS runtime-p4
COPY p4 /usr/local/bin/p4
RUN chmod 0755 /usr/local/bin/p4

FROM ${P4_RUNTIME} AS p4hub-runtime
