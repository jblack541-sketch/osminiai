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
"$VENV/bin/python" -m pip install "litellm[proxy]" >/dev/null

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

set -a
# shellcheck disable=SC1090
source "$ENV_FILE"
set +a
if [[ -z "${LITELLM_MASTER_KEY:-}" || "${LITELLM_MASTER_KEY}" == "change-me-to-a-long-random-string" ]]; then
  echo "Set LITELLM_MASTER_KEY in .env to a long random string first."
  exit 1
fi
PORT="${LITELLM_PORT:-4000}"

# Cloud copy of the config: drop the local-private entry.
CLOUD_CONFIG="$KIT_ROOT/router/.litellm_config.cloud.yaml"
"$VENV/bin/python" - "$KIT_ROOT/router/litellm_config.yaml" "$CLOUD_CONFIG" <<'PY'
import sys
src, dst = sys.argv[1], sys.argv[2]
try:
    import yaml
except ImportError:
    sys.exit("PyYAML is missing; reinstall litellm[proxy].")
cfg = yaml.safe_load(open(src, encoding="utf-8"))
cfg["model_list"] = [m for m in cfg.get("model_list", []) if m.get("model_name") != "local-private"]
yaml.safe_dump(cfg, open(dst, "w", encoding="utf-8"), sort_keys=False)
print("Cloud config written without the local-private route.")
PY
chmod 600 "$CLOUD_CONFIG"

echo
echo "Starting router on http://127.0.0.1:${PORT}/v1 (Ctrl+C to stop)."
echo "To keep it running after you log out, see cpu-box/README.md (systemd or tmux)."
echo "To reach it from your PC, use an SSH tunnel, not a public port:"
echo "  ssh -L ${PORT}:127.0.0.1:${PORT} <user>@<your-box-address>"
exec "$VENV/bin/litellm" --config "$CLOUD_CONFIG" --host 127.0.0.1 --port "$PORT"
