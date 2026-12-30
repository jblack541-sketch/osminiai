#!/usr/bin/env python3
"""Start a real local osminiai server for the Android JVM integration tests.

Usage: android-e2e-server.py <osminiai-binary> <work-dir> [github-env-file]

Starts the server detached, enables the paired-phone listener on loopback, creates a
phone token (the same call the PC's "Phone" pairing button makes), verifies that
approvals/agents are refused (403) before the explicit host grant, grants
`osminiai host phone-control allow` on the host, and prints or appends the
OSMINIAI_E2E_* variables that LiveServerIntegrationTest reads.
"""
import json
import os
import shutil
import subprocess
import sys
import time
import urllib.error
import urllib.request
from pathlib import Path

BIN = str(Path(sys.argv[1]).resolve())
W = Path(sys.argv[2]).resolve()
ENV_FILE = sys.argv[3] if len(sys.argv) > 3 else None
PORT = "17440"
LOCAL = f"http://127.0.0.1:{PORT}"


def call(method, url, body=None, token=None):
    data = None if body is None else json.dumps(body).encode()
    req = urllib.request.Request(url, data=data, method=method)
    if data is not None:
        req.add_header("Content-Type", "application/json")
    if token:
        req.add_header("Authorization", f"Bearer {token}")
    try:
        with urllib.request.urlopen(req, timeout=30) as res:
            return res.status, json.loads(res.read() or b"{}")
    except urllib.error.HTTPError as e:
        raw = e.read() or b"{}"
        try:
            parsed = json.loads(raw)
        except Exception:
            parsed = {"raw": raw.decode("utf-8", "replace")}
        return e.code, parsed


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
    status, invite = call("POST", LOCAL + "/api/team/phone-invite", {})
    if status != 200:
        raise SystemExit(f"phone-invite failed ({status}): {invite}")
    token = invite["token"]
    status, remote = call("GET", LOCAL + "/api/companion/remote")
    port = remote.get("port")
    if status != 200 or not port:
        raise SystemExit(f"phone listener did not start ({status}): {remote}")
    phone_url = f"http://127.0.0.1:{port}"

    # Verify default-off security invariant: newly paired phone must get 403 on
    # approvals and agents until the owner explicitly grants phone-control on the host.
    for path in ("/api/phone/approvals", "/api/phone/agents"):
        code, body = call("GET", phone_url + path, token=token)
        if code != 403:
            raise SystemExit(f"expected 403 before host grant on {path}, got {code}: {body}")

    # Explicitly grant owner approval/agent rights on the computer.
    grant = subprocess.run(
        [BIN, "--home", str(home), "host", "phone-control", "allow"],
        env=env, capture_output=True, text=True, check=False,
    )
    if grant.returncode != 0:
        raise SystemExit(f"host phone-control allow failed: {grant.stdout}\n{grant.stderr}")

    for path in ("/api/phone/approvals", "/api/phone/agents"):
        code, body = call("GET", phone_url + path, token=token)
        if code != 200:
            raise SystemExit(f"expected 200 after host grant on {path}, got {code}: {body}")

    values = {
        "OSMINIAI_E2E_LOCAL_URL": LOCAL,
        "OSMINIAI_E2E_PHONE_URL": phone_url,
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
