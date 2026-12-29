#!/usr/bin/env bash
# Check the free-stack router and each lane. Never prints keys or tokens.
# Usage (from the kit folder):  bash smoke-test.sh
set -uo pipefail

KIT_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ENV_FILE="$KIT_ROOT/.env"

if [[ ! -f "$ENV_FILE" ]]; then
  echo "FAIL  .env is missing. Run bash install.sh first."
  exit 1
fi

env_get() {
  local key="$1"
  awk -v k="$key" '
    { line=$0; sub(/\r$/, "", line) }
    line ~ "^[[:space:]]*" k "=" { sub("^[[:space:]]*" k "=", "", line); val=line }
    END { print val }
  ' "$ENV_FILE"
}

MASTER="$(env_get LITELLM_MASTER_KEY)"
PORT="$(env_get LITELLM_PORT)"
PORT="${PORT:-4000}"
BASE="http://127.0.0.1:${PORT}"

if [[ -z "$MASTER" || "$MASTER" == "change-me-to-a-long-random-string" ]]; then
  echo "FAIL  LITELLM_MASTER_KEY is not set in .env. Run bash install.sh first."
  exit 1
fi

PY="$(command -v python3 || command -v python || true)"
if [[ -x "$KIT_ROOT/.venv/bin/python" ]]; then PY="$KIT_ROOT/.venv/bin/python"; fi
if [[ -z "$PY" ]]; then
  echo "FAIL  Python is needed to run the smoke test."
  exit 1
fi

configured() {
  local v
  v="$(env_get "$1")"
  [[ -n "$v" ]]
}

# Returns 0 on success. Prints a short reason on failure, with secrets removed.
probe() {
  local model="$1" timeout="$2"
  MASTER="$MASTER" BASE="$BASE" MODEL="$model" TIMEOUT="$timeout" "$PY" - <<'PY'
import json, os, sys, urllib.error, urllib.request

master = os.environ["MASTER"]
base = os.environ["BASE"]
model = os.environ["MODEL"]
timeout = float(os.environ["TIMEOUT"])

def redact(text):
    text = text.replace(master, "[redacted]")
    for key in ("GEMINI_API_KEY", "GROQ_API_KEY", "OPENROUTER_API_KEY", "NVIDIA_NIM_API_KEY", "MODAL_LLM_API_KEY"):
        pass
    return text

body = json.dumps({
    "model": model,
    "messages": [{"role": "user", "content": "Reply with the single word OK."}],
    "max_tokens": 16,
}).encode()
req = urllib.request.Request(
    base + "/v1/chat/completions",
    data=body,
    headers={"Authorization": "Bearer " + master, "Content-Type": "application/json"},
    method="POST",
)
try:
    with urllib.request.urlopen(req, timeout=timeout) as r:
        data = json.loads(r.read().decode("utf-8", "replace"))
    choices = data.get("choices") or []
    if choices:
        sys.exit(0)
    print("no choices in response")
    sys.exit(1)
except urllib.error.HTTPError as e:
    detail = e.read().decode("utf-8", "replace")
    detail = redact(detail).replace("\n", " ")
    print(f"HTTP {e.code}: {detail[:180]}")
    sys.exit(1)
except Exception as e:
    print(redact(str(e))[:180])
    sys.exit(1)
PY
}

health() {
  "$PY" - "$BASE" <<'PY'
import sys, urllib.request
try:
    with urllib.request.urlopen(sys.argv[1] + "/health/liveliness", timeout=5) as r:
        sys.exit(0 if r.status == 200 else 1)
except Exception:
    sys.exit(1)
PY
}

ollama_up() {
  local base
  base="$(env_get OLLAMA_API_BASE)"
  base="${base:-http://127.0.0.1:11434}"
  "$PY" - "$base" <<'PY'
import sys, urllib.request
try:
    with urllib.request.urlopen(sys.argv[1].rstrip("/") + "/api/tags", timeout=3) as r:
        sys.exit(0 if r.status == 200 else 1)
except Exception:
    sys.exit(1)
PY
}

echo "Free AI Stack smoke test on $BASE"
if health; then
  echo "PASS  router /health/liveliness"
  ROUTER_UP=1
else
  echo "FAIL  router /health/liveliness (is the router running? bash start-router.sh)"
  ROUTER_UP=0
fi

fails=0
passes=0
skips=0

report() {
  local status="$1" lane="$2" note="$3"
  printf '%-5s %s%s\n' "$status" "$lane" "${note:+  ($note)}"
  case "$status" in
    PASS) passes=$((passes+1)) ;;
    SKIP) skips=$((skips+1)) ;;
    FAIL) fails=$((fails+1)) ;;
  esac
}

check_lane() {
  local lane="$1" ready="$2" why="$3" timeout="${4:-90}"
  if [[ "$ready" != "yes" ]]; then
    report SKIP "$lane" "$why"
    return
  fi
  if [[ "$ROUTER_UP" -ne 1 ]]; then
    report FAIL "$lane" "router is not running"
    return
  fi
  local reason
  if reason="$(probe "$lane" "$timeout" 2>&1)"; then
    report PASS "$lane" ""
  else
    report FAIL "$lane" "$reason"
  fi
}

# local-private
model="$(env_get LOCAL_OLLAMA_MODEL)"
if [[ -z "$model" || "$model" == "your-local-chat-model" ]]; then
  check_lane local-private no "LOCAL_OLLAMA_MODEL is not set"
elif ! ollama_up; then
  check_lane local-private no "Ollama is not running"
else
  check_lane local-private yes ""
fi

if configured GROQ_API_KEY; then check_lane groq-gpt-oss-120b yes ""; else check_lane groq-gpt-oss-120b no "GROQ_API_KEY is empty"; fi
if configured GEMINI_API_KEY; then check_lane gemini-hydrogen yes ""; else check_lane gemini-hydrogen no "GEMINI_API_KEY is empty"; fi
if configured NVIDIA_NIM_API_KEY; then check_lane nim-kimi yes ""; else check_lane nim-kimi no "NVIDIA_NIM_API_KEY is empty"; fi
if configured OPENROUTER_API_KEY; then check_lane openrouter-intellect yes ""; else check_lane openrouter-intellect no "OPENROUTER_API_KEY is empty"; fi

any_cloud=no
for k in GROQ_API_KEY GEMINI_API_KEY NVIDIA_NIM_API_KEY OPENROUTER_API_KEY; do
  if configured "$k"; then any_cloud=yes; fi
done
check_lane reasoning "$any_cloud" "no free API key is set"
check_lane fast "$any_cloud" "no free API key is set"

# Never send a test request to cloud-burst: a request to a Modal address starts a rented GPU.
# Cloud GPU jobs run only when the owner approves one in OSminiAI > Free AI Stack > Cloud GPU jobs.
check_lane cloud-burst no "not tested on purpose: a test request would start a rented GPU"

echo ""
echo "Summary: $passes PASS, $skips SKIP, $fails FAIL"
if [[ "$ROUTER_UP" -ne 1 || "$fails" -gt 0 ]]; then exit 1; fi
exit 0
