#!/usr/bin/env bash
set -euo pipefail

# Container entrypoint for the p4hub pi worker.
#
# Optionally overrides the Basalt provider's baseUrl at runtime with
# $BASALT_OPENAI_BASE_URL so operators can point the worker at their own
# local or LAN inference server without rebuilding the Docker image.
MODELS_JSON="/root/.pi/agent/models.json"

if [ -n "${BASALT_OPENAI_BASE_URL:-}" ]; then
  python3 - "$MODELS_JSON" <<'PY'
import json
import os
import sys

path = sys.argv[1]
base_url = os.environ["BASALT_OPENAI_BASE_URL"]

with open(path, "r", encoding="utf-8") as fh:
    config = json.load(fh)

config.setdefault("providers", {}).setdefault("basalt", {})["baseUrl"] = base_url

with open(path, "w", encoding="utf-8") as fh:
    json.dump(config, fh, indent=2)
    fh.write("\n")
PY
  echo "[entrypoint] basalt baseUrl overridden via BASALT_OPENAI_BASE_URL: ${BASALT_OPENAI_BASE_URL}"
fi

exec pi "$@"
