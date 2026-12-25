FROM node:22-slim

RUN apt-get update && apt-get install -y --no-install-recommends \
    bash \
    build-essential \
    ca-certificates \
    curl \
    git \
    pkg-config \
    python3 \
    ripgrep \
  && rm -rf /var/lib/apt/lists/*

# Install Rust toolchain (cargo, clippy, rustfmt)
ENV RUSTUP_HOME=/usr/local/rustup \
    CARGO_HOME=/usr/local/cargo \
    PATH=/usr/local/cargo/bin:$PATH
RUN curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \
  | sh -s -- -y --profile minimal --component rustfmt,clippy

# Enable pnpm + install pi coding agent
RUN corepack enable && npm install -g @earendil-works/pi-coding-agent

# Install default Basalt model configuration (reads $BASALT_API_KEY from env at runtime)
RUN mkdir -p /root/.pi/agent
COPY models.json /root/.pi/agent/models.json

# Entrypoint: applies runtime BASALT_OPENAI_BASE_URL override to models.json,
# then execs the pi worker with the container's original arguments.
COPY entrypoint.sh /usr/local/bin/p4hub-worker-entrypoint.sh
RUN chmod +x /usr/local/bin/p4hub-worker-entrypoint.sh

WORKDIR /workspace

ENTRYPOINT ["/usr/local/bin/p4hub-worker-entrypoint.sh"]
