#!/usr/bin/env bash
# Test the Altare/container image on a GitHub runner (amd64 or arm64).
#   test-altare-image.sh <image> <out-dir> <arch>
set -uo pipefail
IMG="$1"; OUT="$2"; ARCH="$3"
mkdir -p "$OUT"
VOL="$OUT/data"; rm -rf "$VOL"; mkdir -p "$VOL"
NAME="osminiai-altare-qa"
PEER="osminiai-peer-qa"
NET="osminiai-qa-net"
fail=0
pass() { echo "[PASS] $*"; }
bad() { echo "[FAIL] $*"; fail=1; }
cleanup() { docker rm -f "$NAME" "$PEER" >/dev/null 2>&1; docker network rm "$NET" >/dev/null 2>&1; }
dump_logs() { docker logs "$NAME" > "$OUT/container.log" 2>&1; for f in router agents worker tailnet; do docker exec "$NAME" sh -c "tail -n 60 /data/logs/$f.log" > "$OUT/svc-$f.log" 2>&1; done; sudo chmod -R a+rX "$OUT" 2>/dev/null || chmod -R a+rX "$OUT" 2>/dev/null || true; }
trap 'dump_logs; cleanup' EXIT
cleanup

echo "image arch: $(docker image inspect "$IMG" --format '{{.Architecture}}') (expected $ARCH)"
docker network create "$NET" >/dev/null
docker run -d --name "$NAME" --network "$NET" -v "$VOL:/data" -p 18080:8080 "$IMG" >/dev/null || { bad "container start"; exit 1; }

for i in $(seq 1 90); do
  if curl -fsS -m 3 http://127.0.0.1:18080/health > "$OUT/health.json" 2>/dev/null; then break; fi
  sleep 2
done
cat "$OUT/health.json"; echo
grep -q '"ok": *true' "$OUT/health.json" && pass "container starts and /health is ok" || bad "health"
code=$(curl -s -o /dev/null -w '%{http_code}' http://127.0.0.1:18080/)
[ "$code" = 200 ] && pass "root answers health" || bad "root $code"
code=$(curl -s -o "$OUT/dash.txt" -w '%{http_code}' http://127.0.0.1:18080/ui)
[ "$code" = 404 ] && pass "dashboard is not exposed on the health port" || bad "dashboard reachable on health port ($code)"
code=$(curl -s -o /dev/null -w '%{http_code}' http://127.0.0.1:18080/api/agents)
[ "$code" = 404 ] && pass "agent API is not exposed on the health port" || bad "agent API reachable ($code)"

docker exec "$NAME" sh -c 'cat /data/control/status.json' > "$OUT/status-before.json" 2>/dev/null
cat "$OUT/status-before.json"

# supervisor restarts a killed service
pid=$(docker exec "$NAME" sh -c "cat /data/control/status.json" | python3 -c 'import json,sys; print(json.load(sys.stdin)["services"]["agents"]["pid"])')
docker exec "$NAME" sh -c "kill -9 $pid"
sleep 8
docker exec "$NAME" sh -c "cat /data/control/status.json" > "$OUT/status-after-kill.json"
newpid=$(python3 -c 'import json,sys; d=json.load(open(sys.argv[1])); s=d["services"]["agents"]; print(s["pid"] if s["running"] else "")' "$OUT/status-after-kill.json")
if [ -n "$newpid" ] && [ "$newpid" != "$pid" ]; then pass "supervisor restarted killed agents service ($pid -> $newpid)"; else bad "agents not restarted"; cat "$OUT/status-after-kill.json"; fi
curl -fsS http://127.0.0.1:18080/health >/dev/null && pass "health ok after restart" || bad "health after restart"

# listeners: only the health port may listen on a non-loopback address
docker exec "$NAME" sh -c 'cat /proc/net/tcp /proc/net/tcp6' > "$OUT/tcp.txt" 2>/dev/null
python3 - "$OUT/tcp.txt" "$OUT/listeners.txt" <<'PY'
import sys
rows = []
for line in open(sys.argv[1]).read().splitlines()[1:]:
    f = line.split()
    if len(f) < 4 or f[3] != "0A":
        continue
    addr, port = f[1].split(":")
    rows.append((addr, int(port, 16)))
open(sys.argv[2], "w").write("\n".join(f"{a}:{p}" for a, p in rows) + "\n")
PY
cat "$OUT/listeners.txt"
public=$(awk -F: '$1 !~ /^..00007F$/ && $1 !~ /^00000000000000000000000001000000$/ {print}' "$OUT/listeners.txt" | grep -v -e ':8080$' -e ':7429$' || true)
[ -z "$public" ] && pass "inside the container only health (8080) and the Team link port (7429) listen beyond loopback" || bad "unexpected listeners: $public"
published=$(docker port "$NAME")
echo "published ports: $published"
if echo "$published" | grep -v '^8080/' | grep -q .; then bad "a port other than 8080 is published"; else pass "only the health port is published to the host"; fi

# guides for AI tools
docker exec "$NAME" sh -c 'ls -la /data /data/user; cat /data/AGENTS.md' > "$OUT/guides.txt" 2>&1
grep -q "Use OSminiAI first" "$OUT/guides.txt" && pass "fresh container has the AI guide (AGENTS.md)" || bad "AI guide missing"
docker exec "$NAME" sh -c 'osminiai guide' > "$OUT/guide-output.txt" 2>&1
grep -q "OSminiAI agent guide" "$OUT/guide-output.txt" && grep -q "servers send" "$OUT/guide-output.txt" && pass "osminiai guide prints the agent instructions" || bad "osminiai guide output"
docker exec "$NAME" sh -c 'cat /data/home/README-OSMINIAI.txt; echo; ls -l /etc/profile.d/ 2>&1; cat /etc/profile.d/osminiai-server.sh 2>&1; cat /data/user/.config/osminiai-login-note.sh 2>&1' > "$OUT/login-note.txt" 2>&1
grep -q "Use OSminiAI first" "$OUT/login-note.txt" && pass "fresh container has README-OSMINIAI.txt" || bad "README-OSMINIAI.txt missing"
grep -q "OSminiAI login note" "$OUT/login-note.txt" && pass "fresh container has a login note" || bad "login note missing"
docker exec "$NAME" sh -c 'osminiai --home /data/home servers preflight' > "$OUT/preflight.json" 2>&1 || true

# browser and VROOOM inside the container
docker exec "$NAME" sh -c 'mkdir -p /data/qa && cd /data/qa && python3 - <<PY
import http.server, threading, socketserver, subprocess, json, os, glob
from pathlib import Path
pages = {"/normal.html": "<html><body style=\"background:#123\"><h1 style=\"color:white\">OSminiAI container page</h1></body></html>",
 "/webgl.html": "<html><body><canvas id=c width=320 height=200></canvas><div id=info></div><script>const gl=document.getElementById(\"c\").getContext(\"webgl\");gl.clearColor(0.2,0.7,0.3,1);gl.clear(gl.COLOR_BUFFER_BIT);const d=gl.getExtension(\"WEBGL_debug_renderer_info\");document.getElementById(\"info\").textContent=\"RENDERER: \"+(d?gl.getParameter(d.UNMASKED_RENDERER_WEBGL):gl.getParameter(gl.RENDERER));</script></body></html>"}
class H(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        b = pages.get(self.path, "no").encode(); self.send_response(200); self.send_header("Content-Type","text/html"); self.end_headers(); self.wfile.write(b)
    def log_message(self,*a): pass
srv = socketserver.TCPServer(("127.0.0.1", 18999), H); threading.Thread(target=srv.serve_forever, daemon=True).start()
env = dict(os.environ, OSMINIAI_HOME="/data/qa/home")
res = {}
for name, path, rend in [("normal-page", "/normal.html", None), ("webgl-vrooom", "/webgl.html", "vrooom")]:
    cmd = ["osminiai", "adapters", "run", "headless_browser_screenshot", "--url", "http://127.0.0.1:18999"+path, "--output", name+".png", "--width", "800", "--height", "520", "--wait-ms", "800", "--fresh-profile"]
    if rend: cmd += ["--cpu-renderer", rend]
    p = subprocess.run(cmd, env=env, capture_output=True, text=True, timeout=120)
    shots = glob.glob("/data/qa/home/**/"+name+".png", recursive=True)
    cmd2 = ["osminiai", "adapters", "run", "headless_browser_dump_dom", "--url", "http://127.0.0.1:18999"+path, "--output", name+".html", "--wait-ms", "800", "--fresh-profile"]
    if rend: cmd2 += ["--cpu-renderer", rend]
    d = subprocess.run(cmd2, env=env, capture_output=True, text=True, timeout=120)
    doms = glob.glob("/data/qa/home/**/"+name+".html", recursive=True)
    dom = Path(doms[0]).read_text(errors="replace") if doms else d.stdout
    res[name] = {"rc": p.returncode, "shot_bytes": Path(shots[0]).stat().st_size if shots else 0, "dom": dom[-600:], "err": (p.stderr+d.stderr)[-400:]}
print(json.dumps(res, indent=1))
PY' > "$OUT/browser.json" 2>&1
cat "$OUT/browser.json"
docker cp "$NAME:/data/qa/home" "$OUT/qa-home" >/dev/null 2>&1
find "$OUT/qa-home" -name '*.png' -exec cp {} "$OUT/" \; 2>/dev/null
python3 - "$OUT/browser.json" <<'PY' || fail=1
import json, sys
d = json.load(open(sys.argv[1]))
ok = True
n = d["normal-page"]
print(("[PASS] " if n["rc"] == 0 and n["shot_bytes"] > 1000 else "[FAIL] ") + f"headless page screenshot in container ({n['shot_bytes']} bytes)")
ok &= n["rc"] == 0 and n["shot_bytes"] > 1000
w = d["webgl-vrooom"]
v = "vrooom" in w["dom"].lower()
print(("[PASS] " if w["rc"] == 0 and w["shot_bytes"] > 1000 and v else "[FAIL] ") + f"WebGL screenshot with VROOOM in container ({w['shot_bytes']} bytes, vrooom in renderer: {v})")
ok &= w["rc"] == 0 and w["shot_bytes"] > 1000 and v
sys.exit(0 if ok else 1)
PY
ls -la "$OUT"/*.png 2>/dev/null

# transfer between the container (no SSH) and a peer container, over the docker network
docker exec "$NAME" sh -c 'osminiai --home /data/home servers link-code --json' > "$OUT/link-code.json" 2>&1
docker run -d --name "$PEER" --network "$NET" --entrypoint sleep "$IMG" infinity >/dev/null
docker exec "$PEER" sh -c 'mkdir -p /data/home /peer && osminiai --home /data/home servers name --name peer --json' >/dev/null
docker exec "$NAME" sh -c 'cat /data/home/servers/link-code.txt' > "$OUT/link-code.txt" 2>"$OUT/link-code.err"
docker cp "$OUT/link-code.txt" "$PEER:/peer/link-code.txt" >/dev/null
docker exec "$PEER" sh -c "osminiai --home /data/home servers add --name container --code-file /peer/link-code.txt --url http://$NAME:7429 --kind altare --json" > "$OUT/peer-add.json" 2>&1
grep -q '"ok": true' "$OUT/peer-add.json" && pass "peer connects to the container over the private link (no SSH)" || { bad "peer pairing"; cat "$OUT/peer-add.json"; }
docker exec "$PEER" sh -c 'mkdir -p /data/home/agents/demo && echo hello > /data/home/agents/demo/small.txt && head -c 20000000 /dev/urandom > /data/home/agents/demo/big.bin && osminiai --home /data/home servers send --to container --from agents/demo --dest received/demo --stop-after-bytes 6000000 --json; echo rc=$?; osminiai --home /data/home servers send --to container --from agents/demo --dest received/demo --json' > "$OUT/peer-send.txt" 2>&1
cat "$OUT/peer-send.txt"
grep -q '"resumed_bytes": [1-9]' "$OUT/peer-send.txt" && pass "interrupted transfer to the container resumed" || bad "resume"
a=$(docker exec "$PEER" sha256sum /data/home/agents/demo/big.bin | cut -d' ' -f1)
b=$(docker exec "$NAME" sha256sum /data/home/received/demo/big.bin 2>/dev/null | cut -d' ' -f1)
[ -n "$a" ] && [ "$a" = "$b" ] && pass "20 MB file in container matches SHA-256" || bad "checksum $a vs $b"
docker exec "$PEER" sh -c 'osminiai --home /data/home servers pull --from container --path received/demo --dest pulled --json && osminiai --home /data/home servers backup --from container --json' > "$OUT/peer-pull-backup.txt" 2>&1
c=$(docker exec "$PEER" sh -c 'f=$(find /data/home/pulled -name big.bin | head -1); [ -n "$f" ] && sha256sum "$f"' 2>/dev/null | cut -d' ' -f1)
[ "$a" = "$c" ] && pass "pull back from the container matches SHA-256" || bad "pull checksum"
grep -q '"ok": true' "$OUT/peer-pull-backup.txt" && pass "backup of container data to the peer" || bad "backup"
docker exec "$PEER" sh -c 'osminiai --home /data/home servers control --on container status --json' > "$OUT/peer-control.txt" 2>&1
grep -q '"supervisor"' "$OUT/peer-control.txt" && pass "container managed over the link without SSH (status)" || { bad "control status"; cat "$OUT/peer-control.txt"; }


# user, size, memory, pairing files
uid=$(docker exec "$NAME" ps -eo uid,args | awk '$2 ~ /python/ && $3 ~ /supervise\.py$/ {print $1}' | head -1)
echo "supervisor uid: $uid" | tee "$OUT/user.txt"
[ "$uid" = 10001 ] && pass "container services run as the non-root user osminiai (uid 10001)" || bad "supervisor runs as uid $uid"
docker logs "$NAME" 2>&1 | grep -q "running as user osminiai" && pass "supervisor reports it switched to user osminiai" || bad "no privilege drop message"
img_bytes=$(docker image inspect "$IMG" --format '{{.Size}}')
echo "image size bytes: $img_bytes ($(awk -v b=$img_bytes 'BEGIN{printf "%.2f GB", b/1e9}'))" | tee "$OUT/size.txt"
docker save "$IMG" | gzip -1 | wc -c | awk '{printf "compressed docker save: %.2f GB\n", $1/1e9}' | tee -a "$OUT/size.txt"
sleep 20
docker stats --no-stream --format '{{.MemUsage}}' "$NAME" | tee "$OUT/memory.txt"
echo "memory in use: $(cat "$OUT/memory.txt")"
pass "measured image size and memory (see size.txt, memory.txt)"
sleep 4
docker exec "$NAME" sh -c 'ls -l /data; cat /data/TAILSCALE-SIGN-IN.txt; echo ---; cat /data/LINK-CODE.txt; echo ---; cat /data/home/tailnet/status.json 2>/dev/null' > "$OUT/pairing.txt" 2>&1
cat "$OUT/pairing.txt"
docker exec "$NAME" test -f /data/TAILSCALE-SIGN-IN.txt && pass "/data/TAILSCALE-SIGN-IN.txt exists" || bad "sign-in file missing"
docker exec "$NAME" test -f /data/LINK-CODE.txt && pass "/data/LINK-CODE.txt exists" || bad "link code file missing"
key=$(docker exec "$NAME" sh -c 'cat /data/home/servers/node.json' | python3 -c 'import json,sys; print(json.load(sys.stdin)["link_key"])')
docker logs "$NAME" > "$OUT/container-logs.txt" 2>&1
curl -s http://127.0.0.1:18080/health > "$OUT/health2.json"
if [ -n "$key" ] && ! grep -q "$key" "$OUT/container-logs.txt" && ! grep -q "$key" "$OUT/health2.json"; then pass "link key is not in container logs or /health"; else bad "link key leaked to logs or health"; fi
if docker exec "$NAME" sh -c 'stat -c %a /data/LINK-CODE.txt /data/TAILSCALE-SIGN-IN.txt' | grep -vq 644; then bad "pairing files are not 0644 (readable by the host file view/SFTP)"; else pass "pairing files are 0644 so the host file view or SFTP can read them"; fi
# A reader that is not uid 10001 (as a host file view or SFTP may be) can read the pairing files.
if docker exec -u 65534 "$NAME" sh -c 'test -r /data/LINK-CODE.txt && test -r /data/TAILSCALE-SIGN-IN.txt && test -x /data'; then pass "pairing files readable by another uid (65534)"; else bad "pairing files not readable by another uid"; fi
if docker exec -u 65534 "$NAME" sh -c 'cat /data/home/servers/node.json >/dev/null 2>&1 || cat /data/free-ai-stack/.env >/dev/null 2>&1'; then bad "other secrets readable by another uid"; else pass "link key file and switchboard .env stay unreadable to another uid"; fi
# Simulated Tailscale status (no real tailnet), in a second container with the tailnet helper off.
SIM="osminiai-altare-sim"; docker rm -f "$SIM" >/dev/null 2>&1
docker run -d --name "$SIM" -e OSMINIAI_TAILNET=off "$IMG" >/dev/null
for i in $(seq 1 60); do docker exec "$SIM" test -f /data/LINK-CODE.txt && break; sleep 2; done
docker exec "$SIM" sh -c 'mkdir -p /data/home/tailnet && printf "%s" "{\"state\":\"running\",\"auth_url\":\"\",\"ip4\":\"100.101.102.103\"}" > /data/home/tailnet/status.json'
for i in $(seq 1 15); do docker exec "$SIM" sh -c 'cat /data/LINK-CODE.txt' 2>/dev/null | grep -q '^osmlink1\.' && break; sleep 2; done
code=$(docker exec "$SIM" sh -c 'cat /data/LINK-CODE.txt' | tr -d '\n')
key2=$(docker exec "$SIM" sh -c 'cat /data/home/servers/node.json' | python3 -c 'import json,sys; print(json.load(sys.stdin)["link_key"])')
decoded=$(python3 -c 'import base64,sys; a=sys.argv[1].split(".")[1]; print(base64.urlsafe_b64decode(a + "=" * (-len(a) % 4)).decode())' "$code" 2>/dev/null)
echo "ready code decodes to: $decoded" | tee "$OUT/ready-code.txt"
if [ "$decoded" = "http://100.101.102.103:7429" ] && [ -n "$key2" ] && [ "${code##*.}" = "$key2" ]; then pass "container wrote a ready-to-paste link code with its Tailscale address (simulated status)"; else bad "ready link code wrong: $code"; fi
docker exec "$SIM" sh -c 'printf "%s" "{\"state\":\"needs_login\",\"auth_url\":\"https://login.tailscale.com/a/example\",\"ip4\":\"\"}" > /data/home/tailnet/status.json; rm -f /data/LINK-CODE.txt'
sleep 5
docker exec "$SIM" sh -c 'cat /data/TAILSCALE-SIGN-IN.txt' > "$OUT/signin-sim.txt" 2>&1
docker rm -f "$SIM" >/dev/null 2>&1
docker exec "$NAME" sh -c 'cat /data/home/servers/node.json' | grep -q '"allow_control": true' && bad "control allowed by default" || pass "remote control is off by default"

# clean shutdown
t0=$(date +%s)
docker stop -t 20 "$NAME" >/dev/null
t1=$(date +%s)
ec=$(docker inspect "$NAME" --format '{{.State.ExitCode}}')
docker logs "$NAME" > "$OUT/container.log" 2>&1
tail -5 "$OUT/container.log"
[ "$ec" = 0 ] && pass "clean shutdown on stop (exit $ec, $((t1-t0)) s)" || bad "shutdown exit $ec"
grep -q "\[supervisor.*\] stopped" "$OUT/container.log" && pass "supervisor stopped all services" || bad "no clean stop log"
echo "RESULT fail=$fail"
exit $fail
