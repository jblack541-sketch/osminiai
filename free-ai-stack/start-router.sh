#!/usr/bin/env bash
# Start the OSminiAI free-stack router on http://127.0.0.1:4000/v1
cd "$(dirname "${BASH_SOURCE[0]}")"
exec bash router/start-local.sh
