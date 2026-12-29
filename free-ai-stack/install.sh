#!/usr/bin/env bash
# OSminiAI Free AI Stack - one-command, zero-secrets bootstrap for Linux and macOS.
# Safe to run more than once. Never prints keys or tokens.
#
# Usage (from the kit folder):
#   bash install.sh
#   bash install.sh --skills-dir /path/to/.osminiai/skills
#   bash install.sh --no-skills
#   bash install.sh --skip-packages      # only refresh .env, detection, skills, launcher
set -euo pipefail

KIT_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ENV_FILE="$KIT_ROOT/.env"
EXAMPLE="$KIT_ROOT/.env.example"
VENV="$KIT_ROOT/.venv"
SKILLS_DIR=""
NO_SKILLS=0
SKIP_PACKAGES=0

while [[ $# -gt 0 ]]; do
  case "$1" in
    --skills-dir) SKILLS_DIR="${2:-}"; shift 2 ;;
    --skills-dir=*) SKILLS_DIR="${1#*=}"; shift ;;
    --no-skills) NO_SKILLS=1; shift ;;
    --skip-packages) SKIP_PACKAGES=1; shift ;;
    -h|--help)
      sed -n '2,9p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'
      exit 0 ;;
    *) echo "Unknown option: $1 (try --help)"; exit 2 ;;
  esac
done

say() { printf '%s\n' "$*"; }

# ---------------------------------------------------------------- .env helpers
# Print the value of KEY from .env (used only for non-secret settings).
env_get() {
  local key="$1"
  [[ -f "$ENV_FILE" ]] || return 0
  awk -v k="$key" '
    { line=$0; sub(/^\357\273\277/, "", line); sub(/\r$/, "", line) }
    line ~ "^[[:space:]]*(export[[:space:]]+)?" k "[[:space:]]*=" { sub(/^[^=]*=[[:space:]]*/, "", line); sub(/[[:space:]]+#.*/, "", line); gsub(/[\042\047[:space:]]/, "", line); val=line }
    END { print val }
  ' "$ENV_FILE"
}

# Set KEY=VALUE in .env, replacing the existing line or appending one.
env_set() {
  local key="$1" value="$2" tmp
  tmp="$(mktemp "$KIT_ROOT/.env.tmp.XXXXXX")"
  awk -v k="$key" -v v="$value" '
    BEGIN { done=0 }
    { line=$0; sub(/\r$/, "", line) }
    line ~ "^[[:space:]]*(export[[:space:]]+)?" k "[[:space:]]*=" { if (!done) { print k "=" v; done=1 } ; next }
    { print line }
    END { if (!done) print k "=" v }
  ' "$ENV_FILE" > "$tmp"
  mv "$tmp" "$ENV_FILE"
  chmod 600 "$ENV_FILE" 2>/dev/null || true
}

random_token() {
  "$PY" -c 'import secrets; print(secrets.token_urlsafe(32))'
}

# ---------------------------------------------------------------- Python
PY=""
PY_KIND=""
version_ok() {
  "$1" -c 'import sys; v=sys.version_info; raise SystemExit(0 if (v[0], v[1]) in ((3, 12), (3, 13)) else 1)' >/dev/null 2>&1
}
fallback_ok() {
  "$1" -c 'import sys; raise SystemExit(0 if sys.version_info >= (3, 10) else 1)' >/dev/null 2>&1
}

for cand in "$VENV/bin/python" python3.13 python3.12 python3 python; do
  if command -v "$cand" >/dev/null 2>&1 && version_ok "$cand"; then
    PY="$(command -v "$cand")"; PY_KIND="system"; break
  fi
done

UV=""
if command -v uv >/dev/null 2>&1; then UV="$(command -v uv)"; fi

if [[ -z "$PY" && -n "$UV" ]]; then
  PY_KIND="uv"
  say "No Python 3.12/3.13 found. Using uv to provide Python 3.12 for the kit's .venv."
fi

if [[ -z "$PY" && -z "$UV" ]]; then
  for cand in python3 python; do
    if command -v "$cand" >/dev/null 2>&1 && fallback_ok "$cand"; then
      PY="$(command -v "$cand")"; PY_KIND="fallback"
      say "Warning: Python 3.12 or 3.13 was not found. Using $("$PY" -c 'import sys; print(sys.version.split()[0])')."
      break
    fi
  done
fi

if [[ -z "$PY" && "$PY_KIND" != "uv" ]]; then
  say "Python 3.12 or 3.13 (or uv) is required. Install one, then run this script again."
  say "  uv:     https://docs.astral.sh/uv/getting-started/installation/"
  say "  Python: https://www.python.org/downloads/"
  exit 1
fi

# ---------------------------------------------------------------- packages
if [[ "$SKIP_PACKAGES" -eq 0 ]]; then
  if [[ ! -x "$VENV/bin/python" ]]; then
    say "Creating .venv ..."
    if [[ "$PY_KIND" == "uv" ]]; then
      "$UV" venv --python 3.12 "$VENV" >/dev/null
    else
      "$PY" -m venv "$VENV"
    fi
  fi
  PY="$VENV/bin/python"
  if "$PY" -c 'import importlib.util as u; exit(int(not all(u.find_spec(n) for n in ("litellm","yaml"))))' >/dev/null 2>&1 && [[ -x "$VENV/bin/litellm" ]]; then
    say "The switchboard software is already installed."
  else
    say "Installing the switchboard software (LiteLLM) ..."
    if [[ -n "$UV" ]]; then
      "$UV" pip install --python "$PY" "litellm[proxy]" PyYAML >/dev/null
    else
      "$PY" -m pip install --upgrade pip >/dev/null
      "$PY" -m pip install "litellm[proxy]" PyYAML >/dev/null
    fi
    say "Packages installed."
  fi
else
  if [[ -x "$VENV/bin/python" ]]; then PY="$VENV/bin/python"; fi
  if [[ -z "$PY" ]]; then PY="$(command -v python3 || command -v python)"; fi
fi

# ---------------------------------------------------------------- .env
if [[ ! -f "$ENV_FILE" ]]; then
  cp "$EXAMPLE" "$ENV_FILE"
  say "Created .env from .env.example."
else
  say ".env already exists. Existing values are kept."
fi
chmod 600 "$ENV_FILE" 2>/dev/null || true

MASTER="$(env_get LITELLM_MASTER_KEY)"
if [[ -z "$MASTER" || "$MASTER" == "change-me-to-a-long-random-string" ]]; then
  env_set LITELLM_MASTER_KEY "$(random_token)"
  say "Generated a random LITELLM_MASTER_KEY in .env (not shown)."
else
  say "LITELLM_MASTER_KEY is already set (not shown)."
fi

# ---------------------------------------------------------------- local services
http_get() {
  "$PY" - "$1" <<'PY'
import sys, urllib.request
try:
    with urllib.request.urlopen(sys.argv[1], timeout=3) as r:
        sys.stdout.write(r.read().decode("utf-8", "replace"))
except Exception:
    sys.exit(1)
PY
}

OLLAMA_BASE=http://127.0.0.1:11434
CURRENT_MODEL="$(env_get LOCAL_OLLAMA_MODEL)"
if TAGS="$(http_get "${OLLAMA_BASE%/}/api/tags")"; then
  MODELS="$(printf '%s' "$TAGS" | "$PY" -c '
import json, sys
try:
    data = json.load(sys.stdin)
except Exception:
    data = {}
names = [m.get("name", "") for m in data.get("models", []) if m.get("name")]
print("\n".join(names))
')"
  if [[ -n "$MODELS" ]]; then
    say "Ollama is running. Installed models:"
    printf '%s\n' "$MODELS" | sed 's/^/  - /'
    if [[ -z "$CURRENT_MODEL" || "$CURRENT_MODEL" == "your-local-chat-model" ]]; then
      PICK="$(printf '%s\n' "$MODELS" | grep -viE 'embed|cloud|bge|minilm' | head -n1 || true)"
      if [[ -n "$PICK" ]]; then
        env_set LOCAL_OLLAMA_MODEL "$PICK"
        say "Selected downloaded private chat model: $PICK"
      else
        say "No downloaded private chat model found. See AGENT-SETUP.md."
      fi
    else
      say 'Kept your model setting.'
    fi
  else
    say 'Ollama has no models. See AGENT-SETUP.md before downloading one.'
  fi
else
  say 'For private chat, open Ollama.'
fi

COMFY=http://127.0.0.1:8188
if http_get "${COMFY%/}/system_stats" >/dev/null; then
  say "ComfyUI is running at $COMFY."
else
  say "ComfyUI was not reachable at $COMFY (optional; only needed for local images)."
fi

# ---------------------------------------------------------------- skills
find_skills_dir() {
  if [[ -n "$SKILLS_DIR" ]]; then printf '%s' "$SKILLS_DIR"; return; fi
  if [[ -n "${OSMINIAI_HOME:-}" ]]; then printf '%s' "$OSMINIAI_HOME/skills"; return; fi
  local c
  for c in "$HOME/OSminiAI/.osminiai/skills" "$HOME/.osminiai/skills" "$PWD/.osminiai/skills"; do
    if [[ -d "$c" || -d "$(dirname "$c")" ]]; then printf '%s' "$c"; return; fi
  done
  if [[ -d "$HOME/OSminiAI" ]]; then printf '%s' "$HOME/OSminiAI/.osminiai/skills"; return; fi
  printf ''
}

if [[ "$NO_SKILLS" -eq 0 ]]; then
  TARGET="$(find_skills_dir)"
  if [[ -z "$TARGET" ]]; then
    say "Could not find an OSminiAI data folder. Skills were not installed."
    say "Run again with --skills-dir /path/to/.osminiai/skills if you use OSminiAI."
  else
    mkdir -p "$TARGET"
    for name in free-stack setup-free-stack; do
      src=""
      for cand in "$KIT_ROOT/skills/$name.json" "$KIT_ROOT/osminiai-skill/$name.json" "$KIT_ROOT/osminiai-skill/$name/$name.json"; do
        if [[ -f "$cand" ]]; then src="$cand"; break; fi
      done
      if [[ -n "$src" ]]; then
        cp "$src" "$TARGET/$name.json"
        say "Installed skill $name.json into $TARGET"
      else
        say "Skill file $name.json was not found in the kit."
      fi
    done
  fi
fi

# ---------------------------------------------------------------- launcher
LAUNCHER="$KIT_ROOT/start-router.sh"
if [[ ! -f "$LAUNCHER" ]]; then
  cat > "$LAUNCHER" <<'EOF'
#!/usr/bin/env bash
# Start the OSminiAI free-stack router on http://127.0.0.1:4000/v1
cd "$(dirname "${BASH_SOURCE[0]}")"
exec bash router/start-local.sh
EOF
fi
chmod +x "$LAUNCHER" "$KIT_ROOT/router/start-local.sh" 2>/dev/null || true
say "Launcher ready: start-router.sh"

say ""
say "Next: follow AGENT-SETUP.md to use one free cloud key or private chat on this PC."
say "Then start the switchboard with:  bash start-router.sh"
say "and check chat with:              bash smoke-test.sh"
