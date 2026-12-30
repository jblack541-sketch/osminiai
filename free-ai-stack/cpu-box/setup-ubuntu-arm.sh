#!/usr/bin/env bash
# OSminiAI free cloud server: setup that runs ON the cloud server (Ubuntu, Arm or x86).
# Normally started from your PC by:  python3 cpu-box/cloud-server.py install ...
# Safe to run again: every step checks what is already done.
#
# What it does:
#   1. Installs Python tools (python3-venv) if missing.
#   2. Installs the cloud switchboard (LiteLLM) into .venv.
#   3. Creates .env (mode 600) with a random switchboard password if missing.
#   4. Installs the OSminiAI program sent from your PC (checked against its checksum).
#   5. Registers background services that restart on failure and after a reboot.
#   6. Starts everything on 127.0.0.1 only and runs a self-test.
#
# Options:
#   --foreground   run the switchboard in this terminal (old behaviour, for testing)
#   --no-systemd   do not use systemd; start in the background instead (containers, Lightning AI)
#   --port N       switchboard port (default 4000)
set -euo pipefail

KIT_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
SERVER_ROOT="$(dirname "$KIT_ROOT")"
cd "$KIT_ROOT"
FOREGROUND=0
USE_SYSTEMD=1
PORT_ARG=""
while [[ $# -gt 0 ]]; do
  case "$1" in
    --foreground) FOREGROUND=1 ;;
    --no-systemd) USE_SYSTEMD=0 ;;
    --port) shift; PORT_ARG="${1:-}" ;;
    *) echo "Unknown option: $1"; exit 2 ;;
  esac
  shift
done

echo "== OSminiAI free cloud server setup =="
echo "Architecture: $(uname -m)   Folder: $SERVER_ROOT"
umask 077

if command -v apt-get >/dev/null 2>&1; then
  if ! command -v python3 >/dev/null 2>&1 || ! python3 -c 'import ensurepip' >/dev/null 2>&1; then
    echo "Installing python3 and venv ..."
    SUDO=""; [[ "$(id -u)" -eq 0 ]] || SUDO="sudo"
    $SUDO apt-get update -y >/dev/null
    $SUDO apt-get install -y python3 python3-venv python3-pip >/dev/null
  fi
fi

VENV="$KIT_ROOT/.venv"
if [[ ! -x "$VENV/bin/python" ]]; then
  python3 -m venv "$VENV"
fi
if ! "$VENV/bin/python" -c 'import litellm, yaml' >/dev/null 2>&1; then
  "$VENV/bin/python" -m pip install --upgrade pip >/dev/null
  echo "Installing the switchboard, LiteLLM (this can take a few minutes on Arm) ..."
  "$VENV/bin/python" -m pip install "litellm[proxy]" PyYAML >/dev/null
fi

ENV_FILE="$KIT_ROOT/.env"
if [[ ! -f "$ENV_FILE" ]]; then
  cp "$KIT_ROOT/.env.example" "$ENV_FILE"
  echo "Created .env for the cloud server."
fi
chmod 600 "$ENV_FILE"
# Make a random switchboard password if none is set. It is never printed.
python3 - "$ENV_FILE" <<'PY'
import re, secrets, sys
p = sys.argv[1]
text = open(p, encoding="utf-8-sig").read()
m = re.search(r'(?m)^[ \t]*(?:export[ \t]+)?LITELLM_MASTER_KEY[ \t]*=(.*)$', text)
val = (m.group(1).strip().strip('"\'') if m else "")
if not val or val == "change-me-to-a-long-random-string":
    line = "LITELLM_MASTER_KEY=sk-" + secrets.token_hex(24)
    text = text[:m.start()] + line + text[m.end():] if m else text.rstrip("\n") + "\n" + line + "\n"
    open(p, "w", encoding="utf-8").write(text)
    print("Made a random switchboard password in .env (not shown).")
PY
# The private lane must never be configured on the cloud server.
if grep -Eq '^[ \t]*(LOCAL_OLLAMA_MODEL|OLLAMA_API_BASE)[ \t]*=[ \t]*[^ \t#]' "$ENV_FILE"; then
  sed -i -E 's/^([ \t]*(LOCAL_OLLAMA_MODEL|OLLAMA_API_BASE)[ \t]*=).*/\1/' "$ENV_FILE"
  echo "Cleared private-model settings from the cloud .env (private work stays on your PC)."
fi

PORT="$PORT_ARG"
[[ -n "$PORT" ]] || PORT="$(sed -nE 's/^[ \t]*LITELLM_PORT[ \t]*=[ \t]*([0-9]+).*/\1/p' "$ENV_FILE" | tail -1)"
PORT="${PORT:-4000}"

if [[ "$FOREGROUND" == 1 ]]; then
  echo "Starting a cloud-only switchboard on 127.0.0.1:$PORT (Ctrl+C to stop)."
  exec "$VENV/bin/python" "$KIT_ROOT/cpu-box/cloud_server_service.py" router --port "$PORT"
fi

mkdir -p "$SERVER_ROOT/bin" "$SERVER_ROOT/home" "$SERVER_ROOT/logs" "$SERVER_ROOT/run"
chmod 700 "$SERVER_ROOT/home"
if [[ -f "$SERVER_ROOT/incoming/osminiai-release.tar.gz" ]]; then
  if [[ -f "$SERVER_ROOT/incoming/osminiai-release.tar.gz.sha256" ]]; then
    (cd "$SERVER_ROOT/incoming" && sha256sum -c --quiet osminiai-release.tar.gz.sha256) || { echo "The OSminiAI release bundle arrived damaged. Send it again."; exit 1; }
  fi
  STAGE="$SERVER_ROOT/incoming/release-stage"
  rm -rf "$STAGE"
  mkdir -p "$STAGE"
  tar -xzf "$SERVER_ROOT/incoming/osminiai-release.tar.gz" -C "$STAGE"
  SRC_DIR=""
  if [[ -f "$STAGE/osminiai" ]]; then
    SRC_DIR="$STAGE"
  else
    for candidate in "$STAGE"/*; do
      if [[ -d "$candidate" && -f "$candidate/osminiai" ]]; then
        SRC_DIR="$candidate"
        break
      fi
    done
  fi
  if [[ -z "$SRC_DIR" ]]; then
    rm -rf "$STAGE"
    echo "The OSminiAI release bundle did not contain the osminiai program." >&2
    exit 1
  fi
  rm -rf "$SERVER_ROOT/bin/osminibrowser" "$SERVER_ROOT/bin/vrooom" "$SERVER_ROOT/bin/skills"
  for item in "$SRC_DIR"/*; do
    base="$(basename "$item")"
    [[ "$base" == "free-ai-stack" ]] && continue
    rm -rf "$SERVER_ROOT/bin/$base"
    cp -a "$item" "$SERVER_ROOT/bin/$base"
  done
  chmod 755 "$SERVER_ROOT/bin/osminiai"
  [[ -f "$SERVER_ROOT/bin/osminiai-tailnet" ]] && chmod 755 "$SERVER_ROOT/bin/osminiai-tailnet"
  [[ -f "$SERVER_ROOT/bin/osminibrowser/headless_shell" ]] && chmod 755 "$SERVER_ROOT/bin/osminibrowser/headless_shell"
  rm -rf "$STAGE" "$SERVER_ROOT/incoming/osminiai-release.tar.gz" "$SERVER_ROOT/incoming/osminiai-release.tar.gz.sha256"
  parts=()
  [[ -x "$SERVER_ROOT/bin/osminibrowser/headless_shell" ]] && parts+=("osminibrowser")
  [[ -f "$SERVER_ROOT/bin/vrooom/libvulkan_vrooom.so" ]] && parts+=("vrooom")
  [[ -x "$SERVER_ROOT/bin/osminiai-tailnet" ]] && parts+=("osminiai-tailnet")
  [[ -d "$SERVER_ROOT/bin/skills" ]] && parts+=("skills")
  echo "Installed the OSminiAI release bundle: $("$SERVER_ROOT/bin/osminiai" --version 2>/dev/null || echo unknown) (bundled: ${parts[*]:-none})"
elif [[ -f "$SERVER_ROOT/incoming/osminiai" ]]; then
  if [[ -f "$SERVER_ROOT/incoming/osminiai.sha256" ]]; then
    (cd "$SERVER_ROOT/incoming" && sha256sum -c --quiet osminiai.sha256) || { echo "The OSminiAI program arrived damaged. Send it again."; exit 1; }
  fi
  install -m 755 "$SERVER_ROOT/incoming/osminiai" "$SERVER_ROOT/bin/osminiai"
  rm -f "$SERVER_ROOT/incoming/osminiai" "$SERVER_ROOT/incoming/osminiai.sha256"
  echo "Installed the OSminiAI program: $("$SERVER_ROOT/bin/osminiai" --version 2>/dev/null || echo unknown)"
fi
if [[ ! -x "$SERVER_ROOT/bin/osminiai" ]]; then
  echo "Note: the OSminiAI program is not installed yet, so only the switchboard will run."
  echo "Send it from your PC with: python3 cpu-box/cloud-server.py install ..."
fi

echo "$PORT" > "$SERVER_ROOT/run/router-port"

if [[ "$USE_SYSTEMD" == 1 ]] && command -v systemctl >/dev/null 2>&1 && [[ -d /run/systemd/system ]]; then
  SUDO=""; [[ "$(id -u)" -eq 0 ]] || SUDO="sudo"
  USER_NAME="$(id -un)"
  PY="$VENV/bin/python"
  SVC="$KIT_ROOT/cpu-box/cloud_server_service.py"
  write_unit() {
    local name="$1" desc="$2" cmd="$3" extra="$4"
    $SUDO tee "/etc/systemd/system/$name.service" >/dev/null <<UNIT
[Unit]
Description=$desc
After=network-online.target
Wants=network-online.target

[Service]
User=$USER_NAME
WorkingDirectory=$SERVER_ROOT
ExecStart=$PY $SVC $cmd
Restart=always
RestartSec=5
NoNewPrivileges=true
PrivateTmp=true
$extra

[Install]
WantedBy=multi-user.target
UNIT
  }
  write_unit osminiai-cloud-router "OSminiAI cloud switchboard (cloud lanes only, 127.0.0.1)" "router" ""
  if [[ -x "$SERVER_ROOT/bin/osminiai" ]]; then
    write_unit osminiai-cloud-agents "OSminiAI agents on the cloud server (127.0.0.1)" "agents" "Environment=OSMINIAI_HOME=$SERVER_ROOT/home"
    write_unit osminiai-cloud-worker "OSminiAI cloud job worker (runs queued agent jobs)" "worker" "Environment=OSMINIAI_HOME=$SERVER_ROOT/home"
  fi
  $SUDO systemctl daemon-reload
  $SUDO systemctl enable osminiai-cloud-router >/dev/null 2>&1
  $SUDO systemctl restart osminiai-cloud-router
  if [[ -x "$SERVER_ROOT/bin/osminiai" ]]; then
    $SUDO systemctl enable osminiai-cloud-agents osminiai-cloud-worker >/dev/null 2>&1
    $SUDO systemctl restart osminiai-cloud-agents osminiai-cloud-worker
  fi
  echo "Background services installed; they start again by themselves after a reboot."
else
  echo "systemd is not available here; starting in the background (will not restart by itself after a reboot)."
  OSMINIAI_CLOUD_NO_SYSTEMD=1 bash "$KIT_ROOT/cpu-box/cloud-server-ctl.sh" restart
fi

# Guides for any AI that logs in to this server (AGENTS.md, CLAUDE.md, MCP settings, login note).
if [[ -x "$SERVER_ROOT/bin/osminiai" ]]; then
  if "$SERVER_ROOT/bin/osminiai" --home "$SERVER_ROOT/home" servers guides --yes --workspace "$SERVER_ROOT" >/dev/null 2>&1; then
    echo "Wrote the guides AI tools read on this server (AGENTS.md, CLAUDE.md and others)."
  else
    echo "Note: could not write the AI guides on this server."
  fi
  "$SERVER_ROOT/bin/osminiai" --home "$SERVER_ROOT/home" servers name --role oracle >/dev/null 2>&1 || true
fi

sleep 2
OSMINIAI_CLOUD_NO_SYSTEMD=$([[ "$USE_SYSTEMD" == 1 ]] && echo 0 || echo 1) bash "$KIT_ROOT/cpu-box/cloud-server-ctl.sh" test || true
echo
echo "Done. Reach the server from your PC only through the private tunnel:"
echo "  python3 cpu-box/cloud-server.py open"
