# syntax=docker/dockerfile:1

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
FROM debian:bookworm-slim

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
