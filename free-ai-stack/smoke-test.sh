#!/usr/bin/env bash
set -eu
cd "$(dirname "$0")"
python=.venv/bin/python
[[ -x "$python" ]] || python=python3
exec "$python" router/stack.py check "$@"
