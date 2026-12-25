FROM node:22-slim

RUN apt-get update && apt-get install -y --no-install-recommends \
    bash \
    ca-certificates \
    curl \
    git \
    python3 \
    ripgrep \
  && rm -rf /var/lib/apt/lists/*

RUN npm install -g @earendil-works/pi-coding-agent

# Install default Basalt model configuration (reads $BASALT_API_KEY from env at runtime)
RUN mkdir -p /root/.pi/agent
COPY models.json /root/.pi/agent/models.json

WORKDIR /workspace

ENTRYPOINT ["pi"]
