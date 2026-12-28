#!/usr/bin/env bash
# Start the free-stack router locally on Linux or macOS.
# Usage (from the kit root):  bash router/start-local.sh
# Uses Docker if it is installed and running; otherwise a local Python virtual environment.
set -euo pipefail

KIT_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
ENV_FILE="$KIT_ROOT/.env"
CONFIG="$KIT_ROOT/router/litellm_config.yaml"

if [[ ! -f "$ENV_FILE" ]]; then
  cp "$KIT_ROOT/.env.example" "$ENV_FILE"
  chmod 600 "$ENV_FILE"
  echo "Created .env from .env.example. Edit .env, add your keys, then run this script again."
  exit 1
fi

# Load .env into this process only. Values are never printed.
set -a
# shellcheck disable=SC1090
source "$ENV_FILE"
set +a

if [[ -z "${LITELLM_MASTER_KEY:-}" || "${LITELLM_MASTER_KEY}" == "change-me-to-a-long-random-string" ]]; then
  echo "Set LITELLM_MASTER_KEY in .env to a long random string first."
  exit 1
fi
PORT="${LITELLM_PORT:-4000}"

# Apply LOCAL_OLLAMA_MODEL to a runtime copy of the config (the original file is not edited).
RUNTIME_CONFIG="$KIT_ROOT/router/.litellm_config.runtime.yaml"
if [[ -n "${LOCAL_OLLAMA_MODEL:-}" ]]; then
  sed "s#ollama_chat/your-local-chat-model#ollama_chat/${LOCAL_OLLAMA_MODEL}#" "$CONFIG" > "$RUNTIME_CONFIG"
else
  cp "$CONFIG" "$RUNTIME_CONFIG"
fi
chmod 600 "$RUNTIME_CONFIG"

if command -v docker >/dev/null 2>&1 && docker info >/dev/null 2>&1; then
  echo "Starting router with Docker on http://127.0.0.1:${PORT}/v1 ..."
  export LITELLM_CONFIG_FILE="./.litellm_config.runtime.yaml"
  docker compose --env-file "$ENV_FILE" -f "$KIT_ROOT/router/docker-compose.yml" up -d
else
  VENV="$KIT_ROOT/.venv"
  if [[ ! -x "$VENV/bin/litellm" ]]; then
    echo "Creating Python environment and installing litellm[proxy] ..."
    python3 -m venv "$VENV"
    "$VENV/bin/python" -m pip install --upgrade pip >/dev/null
    "$VENV/bin/python" -m pip install "litellm[proxy]" >/dev/null
  fi
  echo "Starting router on http://127.0.0.1:${PORT}/v1 ... (Ctrl+C to stop)"
  exec "$VENV/bin/litellm" --config "$RUNTIME_CONFIG" --host 127.0.0.1 --port "$PORT"
fi
