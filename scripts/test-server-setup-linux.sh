#!/usr/bin/env bash
# Real spare-PC server setup on a Linux runner (systemd user service), guide refresh
# after a simulated update, the guides step of setup-ubuntu-arm.sh, the bootstrap line
# with a locally built binary, and the dashboard Servers panel in a headless browser.
#   test-server-setup-linux.sh <osminiai binary> <out dir>
set -uo pipefail
BIN=$(realpath "$1"); OUT=$(realpath -m "$2"); ROOT=$(cd "$(dirname "$0")/.." && pwd)
mkdir -p "$OUT"; fail=0
pass() { echo "[PASS] $*"; }
bad() { echo "[FAIL] $*"; fail=1; }
# Keep the runner's real HOME: the systemd user manager reads units from it.
REAL_HOME="$HOME"
export XDG_RUNTIME_DIR="${XDG_RUNTIME_DIR:-/run/user/$(id -u)}"
echo "HOME=$HOME XDG_RUNTIME_DIR=$XDG_RUNTIME_DIR"; ls -ld "$XDG_RUNTIME_DIR" || true
export OSMINIAI_HOME="$OUT/home"
unset OSMINIAI_SERVER_LINK_KEY

echo "== systemd user service"
"$BIN" servers setup --yes --port 7791 --json > "$OUT/setup.json" 2>&1; cat "$OUT/setup.json"
UNIT="$REAL_HOME/.config/systemd/user/osminiai-server.service"
[ -f "$UNIT" ] && pass "setup wrote the systemd user unit" || bad "unit file missing"
for i in $(seq 1 30); do systemctl --user is-active osminiai-server.service >/dev/null 2>&1 && curl -fsS http://127.0.0.1:7791/health >/dev/null 2>&1 && break; sleep 1; done
systemctl --user status osminiai-server.service --no-pager > "$OUT/unit-status.txt" 2>&1; cat "$OUT/unit-status.txt"; systemctl --user is-active osminiai-server.service && pass "osminiai-server.service is active" || { bad "service not active"; systemctl --user status osminiai-server.service --no-pager || true; journalctl --user -u osminiai-server.service --no-pager | tail -30 || true; }
systemctl --user is-enabled osminiai-server.service && pass "service is enabled at boot" || bad "service not enabled"
curl -fsS http://127.0.0.1:7791/health >/dev/null && pass "dashboard answers on port 7791" || bad "dashboard not answering"
ss -ltnp 2>/dev/null | grep -E ':7429 ' || true
[ -f "$REAL_HOME/AGENTS.md" ] && grep -q "Use OSminiAI first" "$REAL_HOME/AGENTS.md" && pass "setup wrote ~/AGENTS.md" || bad "setup did not write ~/AGENTS.md"
ROLE=$(python3 -c 'import json;print(json.load(open("'"$OSMINIAI_HOME"'/servers/node.json"))["role"])' 2>/dev/null)
[ "$ROLE" = "spare-server" ] && pass "role is spare-server" || bad "role is $ROLE"

echo "== dashboard panel screenshot and click-through (plain Chrome)"
PORT=7791
URL="http://127.0.0.1:$PORT/"
# OSminiAI's own browser cannot open the dashboard: the dashboard refuses requests
# carrying the OSminiAI-Agent user agent (host_ui::exclude_agents, HTTP 403), so an
# agent cannot drive the dashboard. Plain Chrome is used for this check.
timeout 60 "$BIN" skills run page-snapshot --var url="$URL" --var output="$OUT/osmini-browser-try.png" > "$OUT/snapshot.txt" 2>&1 || true
echo "OSminiAI browser result: $(grep -o 'navigation failed[^"]*' "$OUT/snapshot.txt" | head -1)" > "$OUT/screenshot-note.txt"
# Second node on this runner, so the panel's Connect, Send, Sync and Backup buttons have a target.
HB="$OUT/homeB"; mkdir -p "$HB"
echo '{"remote_enabled": true, "remote_port": 7439}' > "$HB/companion.json"
OSMINIAI_FEED_BIND=127.0.0.1 "$BIN" --home "$HB" servers link-code --json > "$OUT/b-link.json" 2>&1
OSMINIAI_FEED_BIND=127.0.0.1 "$BIN" --home "$HB" --no-mini --no-update-check ui --port 7793 > "$OUT/nodeB.log" 2>&1 &
PB=$!
for i in $(seq 1 30); do curl -fsS http://127.0.0.1:7793/health >/dev/null 2>&1 && break; sleep 1; done
mkdir -p "$OSMINIAI_HOME/agents/panel-demo"; echo "hello from the dashboard panel" > "$OSMINIAI_HOME/agents/panel-demo/hello.txt"
timeout 240 node "$ROOT/scripts/dashboard-panel-check.mjs" "$URL" "$OUT" "$HB/servers/link-code.txt" "http://127.0.0.1:7439" || fail=1
[ -s "$OUT/dashboard-servers.png" ] && pass "dashboard screenshot saved with plain Chrome, Free AI Stack tab ($(stat -c %s "$OUT/dashboard-servers.png") bytes)" || bad "no dashboard screenshot"
grep -q -- "--port 7791" "$REAL_HOME/.config/systemd/user/osminiai-server.service" && pass "setup from the dashboard kept port 7791" || bad "setup from the dashboard changed the service port"
[ -f "$HB/received/panel-demo/hello.txt" ] && pass "file sent with the panel's Send button arrived on node B" || bad "panel send did not arrive on node B"
[ -d "$OSMINIAI_HOME/server-backups/node-b" ] && pass "panel Backup saved node B data" || bad "panel backup folder missing"
kill $PB 2>/dev/null; wait $PB 2>/dev/null
curl -sS "http://127.0.0.1:$PORT/" -o "$OUT/dashboard.html"; grep -q 'Servers and your computers' "$OUT/dashboard.html" && pass "dashboard page contains the Servers and your computers panel" || bad "panel missing from dashboard HTML"
curl -fsS "http://127.0.0.1:$PORT/api/servers" > "$OUT/api-servers.json" && grep -q '"options"' "$OUT/api-servers.json" && pass "dashboard /api/servers answers" || { bad "/api/servers"; cat "$OUT/api-servers.json"; }

echo "== guide refresh after a simulated update"
G="$REAL_HOME/AGENTS.md"
python3 - "$G" "$OSMINIAI_HOME/servers/guides.json" <<'PY'
import hashlib, json, sys
p, rec = sys.argv[1], sys.argv[2]
t = open(p).read().replace("Use OSminiAI first", "Use OSminiAI first (old text from the previous version)")
open(p, "w").write(t)
r = json.load(open(rec)); r["files"][p] = hashlib.sha256(t.encode()).hexdigest(); r["version"] = "1.9.16"
json.dump(r, open(rec, "w"))
PY
grep -q "old text from the previous version" "$G" && echo "simulated old guide"
systemctl --user restart osminiai-server.service
for i in $(seq 1 30); do curl -fsS http://127.0.0.1:7791/health >/dev/null 2>&1 && break; sleep 1; done
sleep 2
if grep -q "old text from the previous version" "$G"; then bad "guide not refreshed after simulated update"; else grep -q "Use OSminiAI first" "$G" && pass "unchanged guide refreshed to the current text after restart" || bad "guide lost"; fi
# edited guide must be kept
echo "my own edit" >> "$REAL_HOME/CLAUDE.md"
python3 - "$REAL_HOME/CLAUDE.md" <<'PY'
import sys
p=sys.argv[1]; t=open(p).read().replace("Use OSminiAI first", "Use OSminiAI first (old)")
open(p,"w").write(t)
PY
systemctl --user restart osminiai-server.service
for i in $(seq 1 30); do curl -fsS http://127.0.0.1:7791/health >/dev/null 2>&1 && break; sleep 1; done
sleep 2
grep -q "my own edit" "$REAL_HOME/CLAUDE.md" && grep -q "(old)" "$HOME/CLAUDE.md" && pass "guide edited by the user is left alone" || bad "edited guide was overwritten"

echo "== remove setup"
"$BIN" servers remove-setup --yes --json > "$OUT/remove.json" 2>&1; cat "$OUT/remove.json"
[ ! -f "$UNIT" ] && pass "remove-setup deleted the unit" || bad "unit still present"
systemctl --user is-active osminiai-server.service >/dev/null 2>&1 && bad "service still active" || pass "service stopped"

echo "== guides step of setup-ubuntu-arm.sh"
SR="$OUT/oracle-server"; mkdir -p "$SR/bin" "$SR/home"; cp "$BIN" "$SR/bin/osminiai"
sed -n '/^# Guides for any AI that logs in/,/^fi$/p' "$ROOT/free-ai-stack/cpu-box/setup-ubuntu-arm.sh" > "$OUT/guides-step.sh"
cat "$OUT/guides-step.sh"
SERVER_ROOT="$SR" HOME="$REAL_HOME" bash "$OUT/guides-step.sh" > "$OUT/guides-step.txt" 2>&1; cat "$OUT/guides-step.txt"
grep -q "Wrote the guides" "$OUT/guides-step.txt" && pass "setup-ubuntu-arm.sh guides step ran" || bad "guides step failed"
for f in "$REAL_HOME/AGENTS.md" "$SR/AGENTS.md" "$SR/CLAUDE.md" "$SR/home/README-OSMINIAI.txt"; do
  [ -f "$f" ] && grep -q "Use OSminiAI first" "$f" && pass "cloud setup wrote $f" || bad "cloud setup missing $f"
done
python3 -c 'import json;print(json.load(open("'"$SR"'/home/servers/node.json"))["role"])' | grep -q oracle && pass "cloud setup set role oracle" || bad "role not oracle"

echo "== bootstrap line with a locally built binary"
BH="$OUT/bare-user"; mkdir -p "$BH/.local/bin" "$BH/work"; cp "$BIN" "$BH/.local/bin/osminiai"
# The release download is replaced by the locally built binary; the guides half of the line is unchanged.
( cd "$BH/work" && HOME="$BH" OSMINIAI_HOME="$BH/.osminiai" PATH="$BH/.local/bin:$PATH" sh -c 'command -v osminiai >/dev/null && osminiai servers guides --yes' ) > "$OUT/bootstrap.txt" 2>&1; cat "$OUT/bootstrap.txt"
for f in "$BH/AGENTS.md" "$BH/CLAUDE.md" "$BH/work/AGENTS.md"; do
  [ -f "$f" ] && grep -q "install.sh | sh && osminiai servers guides --yes" "$f" && pass "bootstrap wrote $f with the one-line install" || bad "bootstrap missing $f"
done
( cd "$BH/work" && HOME="$BH" OSMINIAI_HOME="$BH/.osminiai" PATH="$BH/.local/bin:$PATH" osminiai guide ) > "$OUT/bootstrap-guide.txt" 2>&1
grep -q "OSminiAI agent guide" "$OUT/bootstrap-guide.txt" && grep -q "servers send" "$OUT/bootstrap-guide.txt" && pass "osminiai guide prints the agent instructions after bootstrap" || bad "guide output after bootstrap"
grep -q 'install.sh | sh && osminiai servers guides --yes' scripts/install.sh 2>/dev/null || true

echo "RESULT fail=$fail"
exit $fail
