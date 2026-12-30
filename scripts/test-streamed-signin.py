#!/usr/bin/env python3
"""End-to-end test for the owner-only streamed sign-in view.

Usage: python3 scripts/test-streamed-signin.py <osminiai-binary> <out-dir>

Verifies:
  1. `osminiai host sign-in` points to Host settings and refuses OSMINIAI_AGENT_COMMAND.
  2. `/api/host/signin/*` rejects missing/bad host key, missing/bad Origin, and agent headers (403).
  3. Starting a streamed sign-in session on a local fake login page streams valid JPEG frames and real URL.
  4. Sending real click + text + paste + click input through `/api/host/signin/input` logs in,
     sets a persistent Max-Age cookie, and navigates to `/dashboard`.
  5. Closing via `/api/host/signin/close` flushes cookies and releases the profile lock cleanly.
  6. A later `headless_browser_dump_dom` job sees the persistent cookie survived.
  7. `osminiai host forget-logins` clears the retained login cookie.

Never prints cookies, keystrokes, or screencast frames.
"""
import base64
import http.server
import json
import os
import socket
import subprocess
import sys
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path

LOGIN_HTML = b"""<!doctype html>
<html>
<head>
  <meta charset="utf-8">
  <title>Fake Login</title>
  <style>
    html, body {
      margin: 0;
      padding: 0;
      width: 1280px;
      height: 800px;
      background: #142030;
      color: #ffffff;
      font-family: sans-serif;
    }
    #user {
      position: fixed;
      left: 100px;
      top: 100px;
      width: 320px;
      height: 48px;
      font-size: 20px;
      box-sizing: border-box;
      border: 2px solid #65edbb;
      background: #ffffff;
      color: #000000;
    }
    #login {
      position: fixed;
      left: 100px;
      top: 180px;
      width: 220px;
      height: 56px;
      font-size: 20px;
      box-sizing: border-box;
      background: #65edbb;
      color: #08121c;
      border: none;
      cursor: pointer;
    }
    #status {
      position: fixed;
      left: 100px;
      top: 260px;
      font-size: 20px;
    }
  </style>
</head>
<body>
  <input id="user" type="text" autocomplete="off">
  <button id="login" type="button">Sign In</button>
  <div id="status">signed-out</div>
  <script>
    document.getElementById('login').addEventListener('click', function() {
      var u = document.getElementById('user').value.trim();
      if (!u) {
        document.getElementById('status').textContent = 'missing-user';
        return;
      }
      fetch('/do-login?user=' + encodeURIComponent(u), {
        method: 'POST',
        credentials: 'same-origin'
      }).then(function() {
        document.getElementById('status').textContent = 'logged-in';
        window.location.href = '/dashboard';
      });
    });
  </script>
</body>
</html>
"""

DASHBOARD_HTML = b"""<!doctype html>
<html>
<head><meta charset="utf-8"><title>Signed In Dashboard</title></head>
<body style="background:#0e261f;color:#fff;font-family:sans-serif;padding:40px">
  <h1>Welcome Dashboard</h1>
  <p id="state">DASHBOARD_REACHED</p>
</body>
</html>
"""


class FakeSiteHandler(http.server.BaseHTTPRequestHandler):
    def log_message(self, fmt, *args):
        return

    def do_GET(self):
        parsed = urllib.parse.urlsplit(self.path)
        if parsed.path == "/login":
            body = LOGIN_HTML
        elif parsed.path == "/dashboard":
            body = DASHBOARD_HTML
        elif parsed.path == "/check":
            cookie_hdr = self.headers.get("Cookie") or ""
            signed_in = "osminiai_auth=alice" in cookie_hdr
            state = "AUTH_STATE=signed_in_as_alice" if signed_in else "AUTH_STATE=signed_out"
            body = f"<!doctype html><html><body><p>{state}</p></body></html>".encode("utf-8")
        else:
            body = b"<!doctype html><html><body>ok</body></html>"
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_POST(self):
        parsed = urllib.parse.urlsplit(self.path)
        if parsed.path == "/do-login":
            qs = urllib.parse.parse_qs(parsed.query)
            user = (qs.get("user") or [""])[0]
            body = b"ok"
            self.send_response(200)
            if user == "alice":
                self.send_header(
                    "Set-Cookie",
                    "osminiai_auth=alice; Path=/; Max-Age=86400; SameSite=Lax",
                )
            self.send_header("Content-Type", "text/plain")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
            return
        self.send_response(404)
        self.end_headers()


def free_port():
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


_NO_PROXY_OPENER = urllib.request.build_opener(urllib.request.ProxyHandler({}))


def http_call(url, method="GET", headers=None, body=None, timeout=30):
    data = json.dumps(body).encode("utf-8") if body is not None else None
    hdrs = dict(headers or {})
    if data is not None and "Content-Type" not in hdrs:
        hdrs["Content-Type"] = "application/json"
    req = urllib.request.Request(url, data=data, headers=hdrs, method=method)
    try:
        with _NO_PROXY_OPENER.open(req, timeout=timeout) as resp:
            raw = resp.read().decode("utf-8", errors="replace")
            return resp.status, dict(resp.headers.items()), json.loads(raw) if raw.strip().startswith("{") else raw
    except urllib.error.HTTPError as e:
        raw = e.read().decode("utf-8", errors="replace")
        parsed = None
        try:
            parsed = json.loads(raw)
        except Exception:
            parsed = raw
        return e.code, dict(e.headers.items()), parsed


def wait_health(base, timeout=30):
    end = time.time() + timeout
    while time.time() < end:
        try:
            status, _, _ = http_call(base + "/health", timeout=2)
            if status == 200:
                return
        except Exception:
            pass
        time.sleep(0.25)
    raise RuntimeError("osminiai ui server did not become healthy")


def run_cli(binary, home, args, env, check=True, timeout=120):
    proc = subprocess.run(
        [str(binary), "--home", str(home), "--no-update-check", *args],
        env=env,
        text=True,
        capture_output=True,
        timeout=timeout,
    )
    if check and proc.returncode != 0:
        raise RuntimeError(f"CLI failed ({proc.returncode}): {(proc.stdout + proc.stderr)[-1500:]}")
    return proc


def main():
    if len(sys.argv) < 3:
        raise SystemExit("Usage: test-streamed-signin.py <osminiai-binary> <out-dir>")
    binary = Path(sys.argv[1]).resolve()
    out_dir = Path(sys.argv[2]).resolve()
    out_dir.mkdir(parents=True, exist_ok=True)
    home = out_dir / "home"
    home.mkdir(parents=True, exist_ok=True)

    site = http.server.ThreadingHTTPServer(("127.0.0.1", 0), FakeSiteHandler)
    threading.Thread(target=site.serve_forever, daemon=True).start()
    site_base = f"http://127.0.0.1:{site.server_port}"

    env = dict(os.environ)
    env.pop("OSMINIAI_BROWSER", None)
    env.pop("OSMINIAI_AGENT_COMMAND", None)
    env["OSMINIAI_HOME"] = str(home)
    env["OSMINIAI_NO_COMPANION"] = "1"
    env["OSMINIAI_AUTOSTART_FREE_STACK"] = "0"

    report = {
        "binary": str(binary),
        "platform": sys.platform,
    }

    # 1. Generate host key & enable keep-login for session 'demo'
    key_out = json.loads(run_cli(binary, home, ["host", "key"], env).stdout)
    host_key = key_out["dashboard_key"]
    run_cli(binary, home, ["host", "keep-login", "demo"], env)

    # 2. Verify CLI `osminiai host sign-in` points to dashboard & refuses agents
    signin_cli = json.loads(run_cli(binary, home, ["host", "sign-in", "demo"], env).stdout)
    agent_env = dict(env, OSMINIAI_AGENT_COMMAND="1")
    signin_agent = run_cli(binary, home, ["host", "sign-in", "demo"], agent_env, check=False)
    report["cli_sign_in"] = {
        "ok": signin_cli.get("ok") is True and "Host settings" in signin_cli.get("message", ""),
        "agent_refused": signin_agent.returncode != 0,
    }

    # 3. Start `osminiai ui` on a local ephemeral port
    ui_port = free_port()
    ui_base = f"http://127.0.0.1:{ui_port}"
    ui_proc = subprocess.Popen(
        [
            str(binary),
            "--home",
            str(home),
            "--no-update-check",
            "--no-mini",
            "ui",
            "--bind",
            f"127.0.0.1:{ui_port}",
            "--no-open",
        ],
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )

    try:
        wait_health(ui_base)

        owner_post_headers = {
            "X-Host-Key": host_key,
            "Origin": ui_base,
        }
        owner_get_headers = {
            "X-Host-Key": host_key,
        }

        # 4. Security checks: missing key, bad key, bad origin, missing origin, agent headers -> 403
        sec = {}
        st, _, _ = http_call(
            ui_base + "/api/host/signin/start",
            method="POST",
            headers={"Origin": ui_base},
            body={"session": "demo", "url": site_base + "/login"},
        )
        sec["missing_key_403"] = st == 403

        st, _, _ = http_call(
            ui_base + "/api/host/signin/start",
            method="POST",
            headers={"Origin": ui_base, "X-Host-Key": "wrong-key"},
            body={"session": "demo", "url": site_base + "/login"},
        )
        sec["bad_key_403"] = st == 403

        st, _, _ = http_call(
            ui_base + "/api/host/signin/start",
            method="POST",
            headers={"X-Host-Key": host_key},
            body={"session": "demo", "url": site_base + "/login"},
        )
        sec["missing_origin_403"] = st == 403

        st, _, _ = http_call(
            ui_base + "/api/host/signin/start",
            method="POST",
            headers={"Origin": "http://evil.example", "X-Host-Key": host_key},
            body={"session": "demo", "url": site_base + "/login"},
        )
        sec["bad_origin_post_403"] = st == 403

        st, _, _ = http_call(
            ui_base + "/api/host/signin/frame?session_id=none",
            method="GET",
            headers={"Origin": "http://evil.example", "X-Host-Key": host_key},
        )
        sec["bad_origin_get_403"] = st == 403

        st, _, _ = http_call(
            ui_base + "/api/host/signin/start",
            method="POST",
            headers={**owner_post_headers, "X-OSminiAI-Agent": "1"},
            body={"session": "demo", "url": site_base + "/login"},
        )
        sec["agent_header_403"] = st == 403

        st, _, _ = http_call(
            ui_base + "/api/host/signin/frame?session_id=none",
            method="GET",
            headers={**owner_get_headers, "User-Agent": "Mozilla/5.0 OSminiAI-Agent"},
        )
        sec["agent_ua_403"] = st == 403

        report["security"] = sec
        assert all(sec.values()), f"Security check failed: {sec}"

        # 5. Start streamed sign-in session on the local fake login page
        st, hdrs, started = http_call(
            ui_base + "/api/host/signin/start",
            method="POST",
            headers=owner_post_headers,
            body={"session": "demo", "url": site_base + "/login"},
            timeout=60,
        )
        hdrs_lower = {k.lower(): v for k, v in hdrs.items()}
        assert st == 200 and started.get("ok") is True, f"start failed: {st} {started}"
        sid = started["session_id"]
        report["start"] = {
            "status": st,
            "has_session_id": bool(sid),
            "cache_control": hdrs_lower.get("cache-control", ""),
            "x_frame_options": hdrs_lower.get("x-frame-options", ""),
        }

        # 6. Wait for first valid JPEG frame on /login
        got_jpeg = False
        first_frame_bytes = 0
        first_url = ""
        first_dims = [0, 0]
        deadline = time.time() + 20
        while time.time() < deadline:
            st, fhdrs, frame = http_call(
                f"{ui_base}/api/host/signin/frame?session_id={urllib.parse.quote(sid)}",
                method="GET",
                headers=owner_get_headers,
            )
            assert st == 200 and frame.get("active") is True, f"frame failed: {st} {frame}"
            first_url = frame.get("url", "")
            first_dims = [frame.get("width", 0), frame.get("height", 0)]
            b64 = frame.get("frame_b64")
            if b64:
                raw = base64.b64decode(b64)
                if len(raw) > 500 and raw[:3] == b"\xff\xd8\xff":
                    got_jpeg = True
                    first_frame_bytes = len(raw)
                    break
            time.sleep(0.2)
        report["first_frame"] = {
            "got_jpeg": got_jpeg,
            "bytes": first_frame_bytes,
            "dims": first_dims,
            "url_has_login": "/login" in first_url,
        }
        assert got_jpeg, "did not receive valid JPEG screencast frame"

        # 7. Actually send click + text + paste + click through /api/host/signin/input
        # Click #user input at (200, 124)
        st, _, res = http_call(
            ui_base + "/api/host/signin/input",
            method="POST",
            headers=owner_post_headers,
            body={"session_id": sid, "kind": "click", "x": 200, "y": 124},
        )
        assert st == 200 and res.get("ok") is True, f"click #user failed: {st} {res}"

        # Type first part via `text` and second part via `paste`
        st, _, res = http_call(
            ui_base + "/api/host/signin/input",
            method="POST",
            headers=owner_post_headers,
            body={"session_id": sid, "kind": "text", "text": "ali"},
        )
        assert st == 200 and res.get("ok") is True, f"text failed: {st} {res}"

        st, _, res = http_call(
            ui_base + "/api/host/signin/input",
            method="POST",
            headers=owner_post_headers,
            body={"session_id": sid, "kind": "paste", "text": "ce"},
        )
        assert st == 200 and res.get("ok") is True, f"paste failed: {st} {res}"

        # Click #login button at (200, 208)
        st, _, res = http_call(
            ui_base + "/api/host/signin/input",
            method="POST",
            headers=owner_post_headers,
            body={"session_id": sid, "kind": "click", "x": 200, "y": 208},
        )
        assert st == 200 and res.get("ok") is True, f"click #login failed: {st} {res}"

        # Poll /frame until real URL updates to /dashboard
        reached_dashboard = False
        dash_url = ""
        deadline = time.time() + 15
        while time.time() < deadline:
            st, _, frame = http_call(
                f"{ui_base}/api/host/signin/frame?session_id={urllib.parse.quote(sid)}",
                method="GET",
                headers=owner_get_headers,
            )
            assert st == 200 and frame.get("active") is True
            dash_url = frame.get("url", "")
            if dash_url.endswith("/dashboard"):
                reached_dashboard = True
                break
            time.sleep(0.2)

        # Also test reload & back navigation
        st, _, _ = http_call(
            ui_base + "/api/host/signin/input",
            method="POST",
            headers=owner_post_headers,
            body={"session_id": sid, "kind": "reload"},
        )
        assert st == 200
        time.sleep(0.3)
        st, _, _ = http_call(
            ui_base + "/api/host/signin/input",
            method="POST",
            headers=owner_post_headers,
            body={"session_id": sid, "kind": "back"},
        )
        assert st == 200
        returned_to_login = False
        deadline = time.time() + 10
        while time.time() < deadline:
            st, _, frame = http_call(
                f"{ui_base}/api/host/signin/frame?session_id={urllib.parse.quote(sid)}",
                method="GET",
                headers=owner_get_headers,
            )
            if "/login" in frame.get("url", ""):
                returned_to_login = True
                break
            time.sleep(0.2)

        report["interaction"] = {
            "reached_dashboard": reached_dashboard,
            "returned_to_login_via_back": returned_to_login,
        }
        assert reached_dashboard, f"never reached /dashboard (last url={dash_url})"

        # 8. Close cleanly via /api/host/signin/close
        st, _, closed = http_call(
            ui_base + "/api/host/signin/close",
            method="POST",
            headers=owner_post_headers,
            body={"session_id": sid},
            timeout=30,
        )
        assert st == 200 and closed.get("ok") is True and closed.get("closed") is True, f"close failed: {st} {closed}"
        st, _, after_close = http_call(
            f"{ui_base}/api/host/signin/frame?session_id={urllib.parse.quote(sid)}",
            method="GET",
            headers=owner_get_headers,
        )
        report["close"] = {
            "closed": True,
            "inactive_after_close": st == 200 and after_close.get("active") is False,
        }
        assert report["close"]["inactive_after_close"]

        # 9. Run a later headless_browser_dump_dom job on the same kept-login session
        dump1_raw = run_cli(
            binary,
            home,
            ["--session", "demo", "adapters", "run", "headless_browser_dump_dom", "--url", site_base + "/check"],
            env,
        ).stdout
        dump1 = json.loads(dump1_raw)
        survived = "AUTH_STATE=signed_in_as_alice" in dump1.get("stdout", "")
        report["later_job"] = {
            "binary": dump1.get("binary", ""),
            "persistent_cookie_survived": survived,
        }
        assert survived, f"persistent cookie did not survive into later headless_browser_dump_dom job (binary={dump1.get('binary')})"

        # 10. Forget logins and confirm the persistent cookie is gone
        run_cli(binary, home, ["host", "forget-logins", "demo"], env)
        dump2_raw = run_cli(
            binary,
            home,
            ["--session", "demo", "adapters", "run", "headless_browser_dump_dom", "--url", site_base + "/check"],
            env,
        ).stdout
        dump2 = json.loads(dump2_raw)
        cleared = (
            "AUTH_STATE=signed_out" in dump2.get("stdout", "")
            and "AUTH_STATE=signed_in_as_alice" not in dump2.get("stdout", "")
        )
        report["forget_logins"] = {
            "cookie_cleared": cleared,
        }
        assert cleared, "forget-logins did not clear the persistent cookie"

        report["ok"] = True
    finally:
        ui_proc.terminate()
        try:
            ui_proc.wait(timeout=10)
        except Exception:
            ui_proc.kill()
            ui_proc.wait(timeout=5)
        site.shutdown()
        (out_dir / "signin-e2e-report.json").write_text(json.dumps(report, indent=2), encoding="utf-8")
        print(json.dumps(report, indent=2))

    ok = (
        report.get("ok") is True
        and report["cli_sign_in"]["ok"]
        and report["cli_sign_in"]["agent_refused"]
        and all(report["security"].values())
        and report["first_frame"]["got_jpeg"]
        and report["interaction"]["reached_dashboard"]
        and report["close"]["inactive_after_close"]
        and report["later_job"]["persistent_cookie_survived"]
        and report["forget_logins"]["cookie_cleared"]
    )
    sys.exit(0 if ok else 1)


if __name__ == "__main__":
    main()
