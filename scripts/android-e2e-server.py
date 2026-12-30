#!/usr/bin/env python3
"""Start a real local osminiai server for the Android JVM integration tests.

Usage: android-e2e-server.py <osminiai-binary> <work-dir> [github-env-file]

Starts the server detached, enables the paired-phone listener on loopback, creates a
phone token (the same call the PC's "Phone" pairing button makes) and prints or appends
the OSMINIAI_E2E_* variables that LiveServerIntegrationTest reads.
"""
import json
import os
import shutil
import subprocess
import sys
import time
import urllib.request
from pathlib import Path

BIN = str(Path(sys.argv[1]).resolve())
W = Path(sys.argv[2]).resolve()
ENV_FILE = sys.argv[3] if len(sys.argv) > 3 else None
PORT = "17440"
LOCAL = f"http://127.0.0.1:{PORT}"


def call(method, path, body=None):
    data = None if body is None else json.dumps(body).encode()
    req = urllib.request.Request(LOCAL + path, data=data, method=method)
    if data is not None:
        req.add_header("Content-Type", "application/json")
    with urllib.request.urlopen(req, timeout=30) as res:
        return json.loads(res.read() or b"{}")


def main():
    shutil.rmtree(W, ignore_errors=True)
    home = W / "home"
    home.mkdir(parents=True)
    env = dict(os.environ, OSMINIAI_FEED_BIND="127.0.0.1")
    env.pop("OSMINIAI_AGENT_COMMAND", None)
    log = open(W / "server.log", "w")
    server = subprocess.Popen(
        [BIN, "--home", str(home), "--no-mini", "--no-update-check", "serve", "--bind", f"127.0.0.1:{PORT}"],
        stdout=log, stderr=subprocess.STDOUT, env=env, start_new_session=True,
    )
    (W / "server.pid").write_text(str(server.pid))
    for _ in range(120):
        try:
            urllib.request.urlopen(LOCAL + "/health", timeout=2).read()
            break
        except Exception:
            if server.poll() is not None:
                raise SystemExit("server exited early:\n" + (W / "server.log").read_text())
            time.sleep(0.5)
    else:
        raise SystemExit("server did not become healthy")
    invite = call("POST", "/api/team/phone-invite", {})
    token = invite["token"]
    remote = call("GET", "/api/companion/remote")
    port = remote.get("port")
    if not port:
        raise SystemExit(f"phone listener did not start: {remote}")
    values = {
        "OSMINIAI_E2E_LOCAL_URL": LOCAL,
        "OSMINIAI_E2E_PHONE_URL": f"http://127.0.0.1:{port}",
        "OSMINIAI_E2E_PHONE_TOKEN": token,
    }
    for key, value in values.items():
        print(f"::add-mask::{value}" if key.endswith("TOKEN") else f"{key}={value}")
    if ENV_FILE:
        with open(ENV_FILE, "a") as f:
            for key, value in values.items():
                f.write(f"{key}={value}\n")
    else:
        for key, value in values.items():
            print(f"export {key}={value}")


main()
