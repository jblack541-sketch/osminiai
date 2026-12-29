#!/usr/bin/env bash
set -eu
cd "$(dirname "$0")/.."
if [[ -x .venv/bin/litellm && -x .venv/bin/python ]]; then
  exec .venv/bin/python router/stack.py start
elif command -v docker >/dev/null && docker info >/dev/null 2>&1; then
  exec docker compose --env-file .env -f router/docker-compose.yml up -d --force-recreate
else
  echo 'Run bash install.sh first. See AGENT-SETUP.md.'
  exit 1
fi
