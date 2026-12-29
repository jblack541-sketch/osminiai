#!/usr/bin/env bash
# Runs ON the cloud server. Used by cloud-server.py from your PC.
#   cloud-server-ctl.sh status | test | stop | start | restart | logs | remove --yes
set -uo pipefail
KIT_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
SERVER_ROOT="$(dirname "$KIT_ROOT")"
UNITS=(osminiai-cloud-router osminiai-cloud-agents osminiai-cloud-worker)
SUDO=""; [[ "$(id -u)" -eq 0 ]] || SUDO="sudo"
use_systemd() {
  [[ "${OSMINIAI_CLOUD_NO_SYSTEMD:-0}" != 1 ]] && command -v systemctl >/dev/null 2>&1 && [[ -d /run/systemd/system ]] && [[ -f /etc/systemd/system/osminiai-cloud-router.service ]]
}
PORT="$(cat "$SERVER_ROOT/run/router-port" 2>/dev/null || echo 4000)"
AGENT_PORT="${OSMINIAI_CLOUD_AGENT_PORT:-7430}"

bg_start() {
  mkdir -p "$SERVER_ROOT/logs" "$SERVER_ROOT/run"
  local py="$KIT_ROOT/.venv/bin/python" svc="$KIT_ROOT/cpu-box/cloud_server_service.py"
  for part in router agents worker; do
    if [[ "$part" != router && ! -x "$SERVER_ROOT/bin/osminiai" ]]; then continue; fi
    local pidf="$SERVER_ROOT/run/$part.pid"
    if [[ -f "$pidf" ]] && kill -0 "$(cat "$pidf")" 2>/dev/null; then continue; fi
    OSMINIAI_HOME="$SERVER_ROOT/home" nohup "$py" "$svc" "$part" >>"$SERVER_ROOT/logs/$part.log" 2>&1 &
    echo $! > "$pidf"
  done
}
bg_stop() {
  for part in worker agents router; do
    local pidf="$SERVER_ROOT/run/$part.pid"
    if [[ -f "$pidf" ]]; then kill "$(cat "$pidf")" 2>/dev/null; rm -f "$pidf"; fi
  done
  sleep 1
}

cmd_status() {
  if use_systemd; then
    for u in "${UNITS[@]}"; do
      printf '%s: %s (starts at boot: %s)\n' "$u" "$(systemctl is-active "$u" 2>/dev/null)" "$(systemctl is-enabled "$u" 2>/dev/null || echo no)"
    done
  else
    for part in router agents worker; do
      local pidf="$SERVER_ROOT/run/$part.pid"
      if [[ -f "$pidf" ]] && kill -0 "$(cat "$pidf")" 2>/dev/null; then echo "$part: running"; else echo "$part: stopped"; fi
    done
  fi
}

wait_http() {
  local url="$1" n=0
  while (( n < 60 )); do
    if curl -s -o /dev/null -m 3 "$url"; then return 0; fi
    sleep 2; n=$((n+1))
  done
  return 1
}

cmd_test() {
  local fail=0
  if wait_http "http://127.0.0.1:$PORT/health/liveliness"; then echo "PASS switchboard answers on 127.0.0.1:$PORT"; else echo "FAIL switchboard not answering"; fail=1; fi
  if [[ ! -x "$SERVER_ROOT/bin/osminiai" ]]; then echo "FAIL the OSminiAI program is not installed, so agents cannot run on this server (only the switchboard)"; fail=1; fi
  if [[ -x "$SERVER_ROOT/bin/osminiai" ]]; then
    if wait_http "http://127.0.0.1:$AGENT_PORT/api/agents"; then echo "PASS agents service answers on 127.0.0.1:$AGENT_PORT"; else echo "FAIL agents service not answering"; fail=1; fi
    if [[ -f "$SERVER_ROOT/home/cloud-server/role.json" ]]; then echo "PASS server is marked as the cloud copy (only agents you moved run here)"; else echo "FAIL cloud role marker missing"; fail=1; fi
  fi
  # Nothing may listen on a public address.
  if command -v ss >/dev/null 2>&1; then
    local pub
    pub="$(ss -ltnH 2>/dev/null | awk '{print $4}' | grep -E ":($PORT|$AGENT_PORT)$" | grep -Ev '^(127\.0\.0\.1|\[::1\]):' || true)"
    if [[ -z "$pub" ]]; then echo "PASS services listen on this server only (127.0.0.1), not on the internet"; else echo "FAIL a service listens publicly: $pub"; fail=1; fi
  fi
  local mode
  mode="$(stat -c %a "$KIT_ROOT/.env" 2>/dev/null || echo missing)"
  if [[ "$mode" == 600 ]]; then echo "PASS settings file .env is private (mode 600)"; else echo "FAIL .env mode is $mode"; fail=1; fi
  local lanes
  lanes="$("$KIT_ROOT/.venv/bin/python" "$KIT_ROOT/cpu-box/cloud_server_service.py" cloud-config 2>/dev/null || echo '{}')"
  if echo "$lanes" | grep -q 'local-private'; then echo "FAIL private lane present on the cloud server"; fail=1; else echo "PASS private lane is not on the cloud server"; fi
  echo "Cloud lanes: $lanes"
  return $fail
}

case "${1:-status}" in
  status) cmd_status ;;
  test) cmd_test ;;
  stop)
    if use_systemd; then $SUDO systemctl stop "${UNITS[@]}" 2>/dev/null; else bg_stop; fi
    echo "Stopped the cloud server services." ;;
  start)
    if use_systemd; then $SUDO systemctl start osminiai-cloud-router; [[ -x "$SERVER_ROOT/bin/osminiai" ]] && $SUDO systemctl start osminiai-cloud-agents osminiai-cloud-worker; else bg_start; fi
    echo "Started the cloud server services." ;;
  restart)
    if use_systemd; then $SUDO systemctl restart osminiai-cloud-router; [[ -x "$SERVER_ROOT/bin/osminiai" ]] && $SUDO systemctl restart osminiai-cloud-agents osminiai-cloud-worker; else bg_stop; bg_start; fi
    echo "Restarted the cloud server services." ;;
  logs)
    if use_systemd; then $SUDO journalctl -u 'osminiai-cloud-*' -n 80 --no-pager; else tail -n 40 "$SERVER_ROOT"/logs/*.log; fi ;;
  remove)
    if [[ "${2:-}" != "--yes" ]]; then echo "Add --yes to remove the OSminiAI cloud server from this machine."; exit 2; fi
    if use_systemd; then
      $SUDO systemctl disable --now "${UNITS[@]}" 2>/dev/null
      $SUDO rm -f /etc/systemd/system/osminiai-cloud-router.service /etc/systemd/system/osminiai-cloud-agents.service /etc/systemd/system/osminiai-cloud-worker.service
      $SUDO systemctl daemon-reload
    else
      bg_stop
    fi
    cd /
    rm -rf "$SERVER_ROOT"
    echo "Removed the OSminiAI cloud server services and files from this machine." ;;
  *) echo "Usage: $0 status|test|stop|start|restart|logs|remove --yes"; exit 2 ;;
esac
