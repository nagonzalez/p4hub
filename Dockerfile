# syntax=docker/dockerfile:1

# Runtime stage selector:
#   runtime    — default image without the p4 CLI (P4HUB_PROVIDER=mock)
#   runtime-p4 — bakes the ./p4 binary from the build context into the image
#                for P4HUB_PROVIDER=cli (see README.md for details)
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

RUN apt-get update \
  && apt-get install -y --no-install-recommends \
    ca-certificates \
    curl \
  && rm -rf /var/lib/apt/lists/*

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
# Stage 4 — optional p4-enabled runtime
#
# Bakes the official p4 CLI into the image for P4HUB_PROVIDER=cli. Place the
# binary at ./p4 in the build context first, e.g.:
#
#   cp "$(command -v p4)" p4
#   docker build --build-arg P4_RUNTIME=runtime-p4 .
#
# Alternatively (and preferred when the host already has p4), mount the host
# binary at runtime instead — see docker-compose.yml and README.md.
# ---------------------------------------------------------------------------
FROM runtime AS runtime-p4
COPY p4 /usr/local/bin/p4
RUN chmod 0755 /usr/local/bin/p4

FROM ${P4_RUNTIME} AS p4hub-runtime
