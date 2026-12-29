#!/usr/bin/env bash
# One-command setup for the always-on CPU router (LiteLLM) on Ubuntu Arm or x86.
# Works on Oracle Cloud Always Free (Ubuntu, Ampere A1 Arm) and Lightning AI CPU Studio.
#
# Usage, from the kit root on the cloud box:
#   bash cpu-box/setup-ubuntu-arm.sh
#
# What it does:
#   1. Installs Python 3 and creates a virtual environment in the kit folder.
#   2. Installs litellm[proxy].
#   3. Creates .env from .env.example if missing (you then add your cloud API keys).
#   4. Writes a cloud copy of the router config with the local-private route removed,
#      because your PC's Ollama is not reachable from the cloud, and private work must stay local.
#   5. Starts the router on 127.0.0.1 only.
set -euo pipefail

KIT_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$KIT_ROOT"

echo "== OSminiAI Free AI Stack: CPU box setup =="
echo "Architecture: $(uname -m)"

if command -v apt-get >/dev/null 2>&1; then
  if ! command -v python3 >/dev/null 2>&1 || ! python3 -m venv --help >/dev/null 2>&1; then
    echo "Installing python3 and venv ..."
    sudo apt-get update -y
    sudo apt-get install -y python3 python3-venv python3-pip
  fi
fi

VENV="$KIT_ROOT/.venv"
if [[ ! -x "$VENV/bin/python" ]]; then
  python3 -m venv "$VENV"
fi
"$VENV/bin/python" -m pip install --upgrade pip >/dev/null
echo "Installing litellm[proxy] (this can take a few minutes on Arm) ..."
"$VENV/bin/python" -m pip install "litellm[proxy]" PyYAML >/dev/null

ENV_FILE="$KIT_ROOT/.env"
if [[ ! -f "$ENV_FILE" ]]; then
  cp "$KIT_ROOT/.env.example" "$ENV_FILE"
  chmod 600 "$ENV_FILE"
  echo
  echo "Created .env. Edit it now and add only your CLOUD API keys and a LITELLM_MASTER_KEY:"
  echo "  nano .env"
  echo "Then run this script again."
  exit 0
fi
chmod 600 "$ENV_FILE"

echo "Starting a cloud-only switchboard. See cpu-box/README.md for private access."
exec "$VENV/bin/python" router/stack.py cloud
