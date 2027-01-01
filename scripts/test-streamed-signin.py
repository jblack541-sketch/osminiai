#!/usr/bin/env python3
"""End-to-end test for the owner-only streamed sign-in view.

Usage: python3 scripts/test-streamed-signin.py <osminiai-binary> <out-dir>

Proves all 5 strict requirements on Linux and Windows without depending on
system Chrome or Playwright:
  1. Drives the REAL dashboard `/host` modal UI in the packaged bundled
     `osminibrowser/headless_shell` via CDP on an isolated temp profile:
     - unlocks `/host`, clicks "Sign in" on the kept-login session row,
     - opens a local fake login page, waits for the streamed `<img>` frame,
     - verifies URL bar, buttons, honest headless note, and live streamed frame,
     - captures `signin-modal.png` of the open modal,
     - drives real input events through the modal's handlers (click, keydown
       typing, paste) AND a `window.open('/popup-login')` popup flow that types
       and pastes a secret, sets the persistent cookie, calls `window.close()`,
       and returns the stream cleanly to the opener.
  2. Proves the persistent cookie survives a clean close (clicking "Done
     signing in" -> `POST /api/host/signin/close`) and is sent on a later
     `headless_browser_dump_dom` job, then is cleared by `host forget-logins`.
  3. Proves agents (`OSMINIAI_AGENT_COMMAND=1`, agent headers/UA, agent/feed
     Bearer token), non-owners (missing or wrong `X-Host-Key`), and
     cross-origin requests (missing or evil `Origin`) are refused with 403.
  4. Proves typed keystrokes, pasted secret text, and base64/JPEG frames NEVER
     appear in `osminiai ui` stdout/stderr or any log/data file under the test
     home directory.
  5. Writes `signin-e2e-report.json` and `signin-modal.png` into `<out-dir>`.

Never prints host keys, cookies, keystrokes, pasted secrets, or screencast frames.
"""
import base64
import http.server
import json
import os
import re
import shutil
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
import zlib
from pathlib import Path

# Unique high-entropy test inputs for click/type/paste and leak checks.
# Never logged or included in reports.
MAIN_TYPED_SECRET = "k7typedmain93"
MAIN_PASTED_SECRET = "PasteMainSecret4821X"
POPUP_TYPED_SECRET = "q4typedpop58"
POPUP_PASTED_SECRET = "PopupPasteSecret9637Z"
COOKIE_NAME = "osminiai_auth"
COOKIE_VALUE = "alice_popup_verified"

LOGIN_HTML = b"""<!doctype html>
<html>
<head>
  <meta charset="utf-8">
  <title>OSminiAI Fake Login</title>
  <style>
    html, body {
      margin: 0;
      padding: 0;
      width: 1280px;
      height: 800px;
      background: #142030;
      color: #eef5fc;
      font-family: system-ui, -apple-system, sans-serif;
      overflow: hidden;
    }
    #banner {
      position: fixed;
      left: 80px;
      top: 40px;
      width: 640px;
      font-size: 28px;
      font-weight: 700;
      color: #65edbb;
    }
    #subtitle {
      position: fixed;
      left: 80px;
      top: 84px;
      width: 680px;
      font-size: 16px;
      color: #b8cde0;
    }
    #user {
      position: fixed;
      left: 80px;
      top: 130px;
      width: 420px;
      height: 48px;
      font-size: 18px;
      padding: 0 12px;
      box-sizing: border-box;
      border: 2px solid #65edbb;
      border-radius: 6px;
      background: #ffffff;
      color: #08121c;
    }
    #popupBtn {
      position: fixed;
      left: 80px;
      top: 210px;
      width: 280px;
      height: 54px;
      font-size: 18px;
      font-weight: 600;
      box-sizing: border-box;
      background: #65edbb;
      color: #08121c;
      border: none;
      border-radius: 6px;
      cursor: pointer;
    }
    #status {
      position: fixed;
      left: 80px;
      top: 292px;
      font-size: 18px;
      color: #ffc46c;
    }
  </style>
</head>
<body>
  <div id="banner">OSminiAI Streamed Sign-In Test Site</div>
  <div id="subtitle">Type or paste into the field below, then click Sign in with popup.</div>
  <input id="user" type="text" autocomplete="off" placeholder="Account identifier">
  <button id="popupBtn" type="button">Sign in with popup</button>
  <div id="status">signed-out</div>
  <script>
    window.addEventListener('message', function(ev) {
      if (ev && ev.data === 'popup-signed-in') {
        document.getElementById('status').textContent = 'popup-signed-in';
      }
    });
    document.getElementById('popupBtn').addEventListener('click', function() {
      var val = document.getElementById('user').value;
      try {
        navigator.sendBeacon('/record-main', JSON.stringify({ value: val }));
      } catch (e) {
        fetch('/record-main', {
          method: 'POST',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify({ value: val }),
          keepalive: true
        });
      }
      document.getElementById('status').textContent = 'opening-popup';
      window.open('/popup-login', 'osminiai_popup', 'width=1280,height=800');
    });
  </script>
</body>
</html>
"""

POPUP_LOGIN_HTML = b"""<!doctype html>
<html>
<head>
  <meta charset="utf-8">
  <title>Popup Sign In</title>
  <style>
    html, body {
      margin: 0;
      padding: 0;
      width: 1280px;
      height: 800px;
      background: #1f1635;
      color: #f4eeff;
      font-family: system-ui, -apple-system, sans-serif;
      overflow: hidden;
    }
    #popupBanner {
      position: fixed;
      left: 80px;
      top: 40px;
      width: 680px;
      font-size: 28px;
      font-weight: 700;
      color: #ffc46c;
    }
    #popupSecret {
      position: fixed;
      left: 80px;
      top: 130px;
      width: 440px;
      height: 48px;
      font-size: 18px;
      padding: 0 12px;
      box-sizing: border-box;
      border: 2px solid #ffc46c;
      border-radius: 6px;
      background: #ffffff;
      color: #08121c;
    }
    #popupSubmit {
      position: fixed;
      left: 80px;
      top: 210px;
      width: 320px;
      height: 54px;
      font-size: 18px;
      font-weight: 600;
      box-sizing: border-box;
      background: #ffc46c;
      color: #161024;
      border: none;
      border-radius: 6px;
      cursor: pointer;
    }
    #popupStatus {
      position: fixed;
      left: 80px;
      top: 292px;
      font-size: 18px;
      color: #65edbb;
    }
  </style>
</head>
<body>
  <div id="popupBanner">Popup Identity Verification</div>
  <input id="popupSecret" type="password" autocomplete="off" placeholder="Popup secret">
  <button id="popupSubmit" type="button">Complete Popup Sign In</button>
  <div id="popupStatus">awaiting-secret</div>
  <script>
    document.getElementById('popupSubmit').addEventListener('click', function() {
      var secret = document.getElementById('popupSecret').value;
      if (!secret) {
        document.getElementById('popupStatus').textContent = 'missing-secret';
        return;
      }
      fetch('/do-popup-login', {
        method: 'POST',
        credentials: 'same-origin',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ secret: secret })
      }).then(function(resp) {
        return resp.json();
      }).then(function(data) {
        if (data && data.ok) {
          document.getElementById('popupStatus').textContent = 'popup-authenticated';
          try {
            if (window.opener) {
              window.opener.postMessage('popup-signed-in', '*');
            }
          } catch (e) {}
          window.close();
        } else {
          document.getElementById('popupStatus').textContent = 'rejected';
        }
      });
    });
  </script>
</body>
</html>
"""


class FakeSiteServer(http.server.ThreadingHTTPServer):
    daemon_threads = True

    def __init__(self, server_address, handler_cls):
        super().__init__(server_address, handler_cls)
        self.state_lock = threading.Lock()
        self.state = {
            "main_input_matched": False,
            "main_input_len": 0,
            "popup_opened": False,
            "popup_secret_matched": False,
            "popup_secret_len": 0,
            "dashboard_cookie_seen": False,
        }


class FakeSiteHandler(http.server.BaseHTTPRequestHandler):
    def log_message(self, fmt, *args):
        return

    def _has_auth_cookie(self):
        cookie_hdr = self.headers.get("Cookie") or ""
        return f"{COOKIE_NAME}={COOKIE_VALUE}" in cookie_hdr

    def _send_bytes(self, status, body, content_type="text/html; charset=utf-8", extra_headers=None):
        self.send_response(status)
        self.send_header("Content-Type", content_type)
        self.send_header("Cache-Control", "no-store")
        for k, v in (extra_headers or []):
            self.send_header(k, v)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        parsed = urllib.parse.urlsplit(self.path)
        if parsed.path == "/login":
            self._send_bytes(200, LOGIN_HTML)
        elif parsed.path == "/popup-login":
            with self.server.state_lock:
                self.server.state["popup_opened"] = True
            self._send_bytes(200, POPUP_LOGIN_HTML)
        elif parsed.path == "/dashboard":
            signed_in = self._has_auth_cookie()
            with self.server.state_lock:
                if signed_in:
                    self.server.state["dashboard_cookie_seen"] = True
            state = "AUTH_STATE=signed_in_as_alice" if signed_in else "AUTH_STATE=signed_out"
            body = (
                "<!doctype html><html><head><meta charset='utf-8'><title>Signed In Dashboard</title></head>"
                "<body style='background:#0e261f;color:#fff;font-family:sans-serif;padding:40px'>"
                f"<h1>Welcome Dashboard</h1><p id='state'>DASHBOARD_REACHED {state}</p>"
                "</body></html>"
            ).encode("utf-8")
            self._send_bytes(200, body)
        elif parsed.path == "/check":
            signed_in = self._has_auth_cookie()
            state = "AUTH_STATE=signed_in_as_alice" if signed_in else "AUTH_STATE=signed_out"
            body = f"<!doctype html><html><body><p>{state}</p></body></html>".encode("utf-8")
            self._send_bytes(200, body)
        else:
            self._send_bytes(200, b"<!doctype html><html><body>ok</body></html>")

    def do_POST(self):
        parsed = urllib.parse.urlsplit(self.path)
        length = int(self.headers.get("Content-Length") or 0)
        raw = self.rfile.read(length) if length > 0 else b""
        payload = {}
        try:
            payload = json.loads(raw.decode("utf-8", errors="replace")) if raw else {}
        except Exception:
            payload = {}

        if parsed.path == "/record-main":
            val = str(payload.get("value", ""))
            expected = MAIN_TYPED_SECRET + MAIN_PASTED_SECRET
            with self.server.state_lock:
                self.server.state["main_input_len"] = len(val)
                self.server.state["main_input_matched"] = val == expected
            self._send_bytes(200, b'{"ok":true}', content_type="application/json")
            return

        if parsed.path == "/do-popup-login":
            secret = str(payload.get("secret", ""))
            expected = POPUP_TYPED_SECRET + POPUP_PASTED_SECRET
            matched = secret == expected
            with self.server.state_lock:
                self.server.state["popup_secret_len"] = len(secret)
                self.server.state["popup_secret_matched"] = matched
            extra = []
            if matched:
                extra.append(
                    (
                        "Set-Cookie",
                        f"{COOKIE_NAME}={COOKIE_VALUE}; Path=/; Max-Age=86400; SameSite=Lax",
                    )
                )
            body = json.dumps({"ok": matched}).encode("utf-8")
            self._send_bytes(200, body, content_type="application/json", extra_headers=extra)
            return

        self._send_bytes(404, b'{"ok":false}', content_type="application/json")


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
            stripped = raw.strip()
            parsed = json.loads(raw) if stripped.startswith(("{", "[")) else raw
            return resp.status, dict(resp.headers.items()), parsed
    except urllib.error.HTTPError as e:
        raw = e.read().decode("utf-8", errors="replace")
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
        encoding="utf-8",
        errors="replace",
        capture_output=True,
        timeout=timeout,
    )
    if check and proc.returncode != 0:
        raise RuntimeError(f"CLI failed ({proc.returncode}): {(proc.stdout + proc.stderr)[-1500:]}")
    return proc


def find_bundled_browser(osminiai_binary: Path) -> Path:
    """Locate the packaged OSminiBrowser headless_shell beside the osminiai binary."""
    browser_dir = osminiai_binary.parent / "osminibrowser"
    if os.name == "nt":
        names = [
            "headless_shell.exe",
            "chrome-headless-shell.exe",
            "headless_shell",
            "chrome-headless-shell",
        ]
    else:
        names = ["headless_shell", "chrome-headless-shell"]
    for name in names:
        candidate = browser_dir / name
        if candidate.is_file():
            return candidate
    raise RuntimeError(f"Packaged bundled OSminiBrowser not found under {browser_dir}")


def drain_stream(stream, chunks):
    try:
        for chunk in iter(lambda: stream.read(4096), ""):
            chunks.append(chunk)
    except Exception:
        pass
    finally:
        try:
            stream.close()
        except Exception:
            pass


def inspect_png(png_path: Path, sample_limit: int = 256):
    """Validate an 8-bit RGB/RGBA PNG using only stdlib and count distinct RGB colors."""
    raw = png_path.read_bytes()
    if raw[:8] != b"\x89PNG\r\n\x1a\n":
        raise ValueError(f"{png_path} does not have a valid PNG signature")
    width = height = bit_depth = color_type = 0
    idat = bytearray()
    pos = 8
    while pos + 8 <= len(raw):
        length, ctype = struct.unpack(">I4s", raw[pos : pos + 8])
        pos += 8
        data = raw[pos : pos + length]
        pos += length + 4
        if ctype == b"IHDR":
            width, height, bit_depth, color_type, comp, flt, interlace = struct.unpack(">IIBBBBB", data)
            if comp != 0 or flt != 0 or interlace != 0:
                return len(raw), width, height, -1
        elif ctype == b"IDAT":
            idat.extend(data)
        elif ctype == b"IEND":
            break
    if bit_depth != 8 or color_type not in (2, 6) or width == 0 or height == 0:
        return len(raw), width, height, -1

    bpp = 3 if color_type == 2 else 4
    stride = width * bpp
    decompressed = zlib.decompress(bytes(idat))
    if len(decompressed) < height * (stride + 1):
        raise ValueError("Truncated PNG image data")

    prev = bytearray(stride)
    colors = set()
    offset = 0
    for _ in range(height):
        ftype = decompressed[offset]
        offset += 1
        row = bytearray(decompressed[offset : offset + stride])
        offset += stride
        if ftype == 1:
            for i in range(bpp, stride):
                row[i] = (row[i] + row[i - bpp]) & 0xFF
        elif ftype == 2:
            for i in range(stride):
                row[i] = (row[i] + prev[i]) & 0xFF
        elif ftype == 3:
            for i in range(stride):
                left = row[i - bpp] if i >= bpp else 0
                row[i] = (row[i] + ((left + prev[i]) >> 1)) & 0xFF
        elif ftype == 4:
            for i in range(stride):
                a = row[i - bpp] if i >= bpp else 0
                b = prev[i]
                c = prev[i - bpp] if i >= bpp else 0
                p = a + b - c
                pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
                pr = a if (pa <= pb and pa <= pc) else (b if pb <= pc else c)
                row[i] = (row[i] + pr) & 0xFF
        elif ftype != 0:
            return len(raw), width, height, -1
        for i in range(0, stride, bpp * 4):
            colors.add((row[i], row[i + 1], row[i + 2]))
            if len(colors) >= sample_limit:
                return len(raw), width, height, len(colors)
        prev = row
    return len(raw), width, height, len(colors)


class CdpClient:
    """Minimal stdlib-only RFC 6455 WebSocket + Chrome DevTools Protocol client."""

    def __init__(self, ws_url: str, timeout: float = 20.0):
        parsed = urllib.parse.urlsplit(ws_url)
        if parsed.scheme != "ws":
            raise ValueError(f"Unsupported CDP WebSocket URL: {ws_url}")
        host = parsed.hostname or "127.0.0.1"
        port = parsed.port or 80
        path = parsed.path or "/"
        if parsed.query:
            path = f"{path}?{parsed.query}"

        self._sock = socket.create_connection((host, port), timeout=timeout)
        self._buf = bytearray()
        self._next_id = 0

        ws_key = base64.b64encode(os.urandom(16)).decode("ascii")
        req = (
            f"GET {path} HTTP/1.1\r\n"
            f"Host: {host}:{port}\r\n"
            "Upgrade: websocket\r\n"
            "Connection: Upgrade\r\n"
            f"Sec-WebSocket-Key: {ws_key}\r\n"
            "Sec-WebSocket-Version: 13\r\n"
            "\r\n"
        ).encode("ascii")
        self._sock.sendall(req)

        deadline = time.monotonic() + timeout
        while b"\r\n\r\n" not in self._buf:
            rem = deadline - time.monotonic()
            if rem <= 0:
                raise TimeoutError("Timed out waiting for CDP WebSocket handshake")
            self._sock.settimeout(rem)
            chunk = self._sock.recv(4096)
            if not chunk:
                raise ConnectionError("CDP socket closed during WebSocket handshake")
            self._buf.extend(chunk)

        hdr_end = self._buf.index(b"\r\n\r\n")
        hdr_bytes = bytes(self._buf[:hdr_end])
        del self._buf[: hdr_end + 4]
        status_line = hdr_bytes.split(b"\r\n", 1)[0].decode("latin1", errors="replace")
        if " 101 " not in status_line:
            raise RuntimeError(f"CDP WebSocket upgrade failed: {status_line}")

    def close(self):
        try:
            self._send_frame(0x8, b"")
        except Exception:
            pass
        try:
            self._sock.close()
        except Exception:
            pass

    def _recv_exact(self, n: int, deadline: float) -> bytes:
        while len(self._buf) < n:
            rem = deadline - time.monotonic()
            if rem <= 0:
                raise TimeoutError("Timed out reading from CDP WebSocket")
            self._sock.settimeout(rem)
            chunk = self._sock.recv(max(65536, n - len(self._buf)))
            if not chunk:
                raise ConnectionError("CDP WebSocket closed unexpectedly")
            self._buf.extend(chunk)
        out = bytes(self._buf[:n])
        del self._buf[:n]
        return out

    def _send_frame(self, opcode: int, payload: bytes):
        fin_opcode = 0x80 | (opcode & 0x0F)
        length = len(payload)
        mask_key = os.urandom(4)
        header = bytearray([fin_opcode])
        if length < 126:
            header.append(0x80 | length)
        elif length < 65536:
            header.append(0x80 | 126)
            header.extend(struct.pack("!H", length))
        else:
            header.append(0x80 | 127)
            header.extend(struct.pack("!Q", length))
        header.extend(mask_key)
        masked = bytes(b ^ mask_key[i & 3] for i, b in enumerate(payload))
        self._sock.sendall(bytes(header) + masked)

    def _recv_message(self, deadline: float) -> str:
        fragments = []
        while True:
            b1, b2 = self._recv_exact(2, deadline)
            fin = bool(b1 & 0x80)
            opcode = b1 & 0x0F
            masked = bool(b2 & 0x80)
            length = b2 & 0x7F
            if length == 126:
                (length,) = struct.unpack("!H", self._recv_exact(2, deadline))
            elif length == 127:
                (length,) = struct.unpack("!Q", self._recv_exact(8, deadline))
            mask_key = self._recv_exact(4, deadline) if masked else None
            payload = self._recv_exact(length, deadline) if length else b""
            if mask_key is not None:
                payload = bytes(b ^ mask_key[i & 3] for i, b in enumerate(payload))

            if opcode == 0x9:  # Ping
                self._send_frame(0xA, payload)
                continue
            if opcode == 0xA:  # Pong
                continue
            if opcode == 0x8:  # Close
                raise ConnectionError("CDP WebSocket closed by browser")
            fragments.append(payload)
            if fin:
                return b"".join(fragments).decode("utf-8", errors="replace")

    def send(self, method: str, params=None, timeout: float = 30.0):
        self._next_id += 1
        req_id = self._next_id
        msg = json.dumps({"id": req_id, "method": method, "params": params or {}}).encode("utf-8")
        self._send_frame(0x1, msg)
        deadline = time.monotonic() + timeout
        while True:
            raw = self._recv_message(deadline)
            data = json.loads(raw)
            if data.get("id") == req_id:
                if "error" in data:
                    raise RuntimeError(f"CDP {method} failed: {data['error']}")
                return data.get("result", {})
            if data.get("method") == "Page.javascriptDialogOpening":
                # Auto-accept unexpected JS dialogs so the test never hangs.
                self._next_id += 1
                ack = json.dumps(
                    {
                        "id": self._next_id,
                        "method": "Page.handleJavaScriptDialog",
                        "params": {"accept": True},
                    }
                ).encode("utf-8")
                self._send_frame(0x1, ack)

    def eval(self, expression: str, await_promise: bool = True, timeout: float = 20.0):
        res = self.send(
            "Runtime.evaluate",
            {
                "expression": expression,
                "awaitPromise": await_promise,
                "returnByValue": True,
            },
            timeout=timeout,
        )
        if "exceptionDetails" in res:
            exc = res["exceptionDetails"]
            desc = (exc.get("exception") or {}).get("description") or exc.get("text") or str(exc)
            raise RuntimeError(f"Page JS exception: {desc}")
        return (res.get("result") or {}).get("value")

    def wait_for(self, js_expr: str, timeout: float = 20.0, interval: float = 0.12, label: str = "condition"):
        deadline = time.monotonic() + timeout
        last_err = None
        while time.monotonic() < deadline:
            try:
                val = self.eval(js_expr)
                if val:
                    return val
            except Exception as err:
                last_err = err
            time.sleep(interval)
        raise TimeoutError(f"Timed out waiting for {label}" + (f" (last error: {last_err})" if last_err else ""))

    def click_point(self, x: float, y: float):
        self.send("Input.dispatchMouseEvent", {"type": "mouseMoved", "x": x, "y": y, "modifiers": 0})
        self.send(
            "Input.dispatchMouseEvent",
            {"type": "mousePressed", "x": x, "y": y, "button": "left", "buttons": 1, "clickCount": 1, "modifiers": 0},
        )
        self.send(
            "Input.dispatchMouseEvent",
            {"type": "mouseReleased", "x": x, "y": y, "button": "left", "buttons": 0, "clickCount": 1, "modifiers": 0},
        )

    def click_element(self, js_element_expr: str, label: str = "element"):
        rect = self.eval(
            f"""(() => {{
              const el = {js_element_expr};
              if (!el) return null;
              el.scrollIntoView({{ block: 'center', inline: 'center' }});
              const r = el.getBoundingClientRect();
              return {{ left: r.left, top: r.top, width: r.width, height: r.height }};
            }})()"""
        )
        if not rect or rect["width"] <= 0 or rect["height"] <= 0:
            raise RuntimeError(f"Element {label} is not visible/clickable: {rect}")
        cx = rect["left"] + rect["width"] / 2.0
        cy = rect["top"] + rect["height"] / 2.0
        self.click_point(cx, cy)


class OuterHeadlessBrowser:
    """Runs the packaged bundled osminibrowser/headless_shell with CDP on an isolated profile."""

    def __init__(self, browser_bin: Path, profile_dir: Path, viewport=(1440, 1200)):
        self.browser_bin = browser_bin
        self.profile_dir = profile_dir
        self.viewport = viewport
        self.proc = None
        self.cdp = None
        self._stderr_chunks = []
        self._stderr_thread = None

    def start(self) -> CdpClient:
        self.profile_dir.mkdir(parents=True, exist_ok=True)
        w, h = self.viewport
        args = [
            str(self.browser_bin),
            "--headless",
            "--disable-gpu",
            "--disable-dev-shm-usage",
            "--no-first-run",
            "--no-default-browser-check",
            f"--user-data-dir={self.profile_dir}",
            "--remote-debugging-port=0",
            "--remote-debugging-address=127.0.0.1",
            "--remote-allow-origins=*",
            f"--window-size={w},{h}",
            "--disable-extensions",
            "--disable-component-extensions-with-background-pages",
            "--disable-background-networking",
            "--disable-sync",
            "--disable-default-apps",
            "--disable-popup-blocking",
            "--disable-background-timer-throttling",
            "--disable-backgrounding-occluded-windows",
            "--disable-renderer-backgrounding",
            "--force-color-profile=srgb",
            "--hide-scrollbars",
            "--mute-audio",
            "--noerrdialogs",
            "--password-store=basic",
            "--use-mock-keychain",
            # Explicit owner browser User-Agent (must NOT contain OSminiAI-Agent).
            "--user-agent=Mozilla/5.0 AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36",
        ]
        if os.name != "nt":
            args.append("--no-sandbox")
        args.append("about:blank")

        env = dict(os.environ)
        env.pop("OSMINIAI_AGENT_COMMAND", None)
        self.proc = subprocess.Popen(
            args,
            env=env,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.PIPE,
            text=True,
            encoding="utf-8",
            errors="replace",
        )
        self._stderr_thread = threading.Thread(
            target=drain_stream, args=(self.proc.stderr, self._stderr_chunks), daemon=True
        )
        self._stderr_thread.start()

        port = self._wait_for_devtools_port(timeout=25.0)
        page_ws = self._wait_for_page_ws(port, timeout=15.0)
        self.cdp = CdpClient(page_ws, timeout=20.0)
        self.cdp.send("Page.enable")
        self.cdp.send("Runtime.enable")
        self.cdp.send(
            "Emulation.setDeviceMetricsOverride",
            {"width": w, "height": h, "deviceScaleFactor": 1, "mobile": False},
        )
        return self.cdp

    def _wait_for_devtools_port(self, timeout: float) -> int:
        active_port_file = self.profile_dir / "DevToolsActivePort"
        ws_re = re.compile(r"DevTools listening on ws://[^:\s]+:(\d+)/")
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            if active_port_file.is_file():
                try:
                    lines = active_port_file.read_text(encoding="utf-8", errors="replace").splitlines()
                    if lines and lines[0].strip().isdigit():
                        port = int(lines[0].strip())
                        if port > 0:
                            return port
                except Exception:
                    pass
            stderr_text = "".join(self._stderr_chunks)
            m = ws_re.search(stderr_text)
            if m:
                return int(m.group(1))
            if self.proc.poll() is not None:
                tail = "".join(self._stderr_chunks)[-1200:]
                raise RuntimeError(f"Outer headless_shell exited early ({self.proc.returncode}): {tail}")
            time.sleep(0.1)
        tail = "".join(self._stderr_chunks)[-1200:]
        raise TimeoutError(f"Outer headless_shell DevTools port did not become ready: {tail}")

    def _wait_for_page_ws(self, port: int, timeout: float) -> str:
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            try:
                st, _, targets = http_call(f"http://127.0.0.1:{port}/json/list", timeout=3)
                if st == 200 and isinstance(targets, list):
                    for t in targets:
                        if t.get("type") == "page" and t.get("webSocketDebuggerUrl"):
                            return t["webSocketDebuggerUrl"]
            except Exception:
                pass
            time.sleep(0.15)
        raise TimeoutError("Outer headless_shell did not expose a page DevTools target")

    def stop(self):
        if self.cdp is not None:
            try:
                self.cdp.send("Browser.close", timeout=3.0)
            except Exception:
                pass
            self.cdp.close()
            self.cdp = None
        if self.proc is not None:
            try:
                self.proc.wait(timeout=5)
            except Exception:
                try:
                    self.proc.terminate()
                    self.proc.wait(timeout=5)
                except Exception:
                    try:
                        self.proc.kill()
                        self.proc.wait(timeout=3)
                    except Exception:
                        pass
            self.proc = None
        if self._stderr_thread is not None:
            self._stderr_thread.join(timeout=2)
            self._stderr_thread = None


def wait_modal_input_idle(cdp: CdpClient, min_count: int = 0, timeout: float = 15.0):
    cdp.wait_for(
        f"window.__testInFlightInputs === 0 && window.__testInputCount >= {min_count}",
        timeout=timeout,
        interval=0.05,
        label="modal input completion",
    )


def click_in_signin_stage(cdp: CdpClient, remote_x: float, remote_y: float):
    """Click a remote viewport coordinate via real CDP mouse events on #signinImg."""
    wait_modal_input_idle(cdp)
    geom = cdp.eval(
        """(() => {
          const img = document.getElementById('signinImg');
          const stage = document.getElementById('signinStage');
          if (!img || img.hidden || !stage) return null;
          stage.scrollTop = 0;
          stage.scrollLeft = 0;
          const ir = img.getBoundingClientRect();
          const sr = stage.getBoundingClientRect();
          return {
            img: { left: ir.left, top: ir.top, width: ir.width, height: ir.height },
            stage: { left: sr.left, top: sr.top, right: sr.right, bottom: sr.bottom },
            remoteW: signin.width || img.naturalWidth || 1280,
            remoteH: signin.height || img.naturalHeight || 800
          };
        })()"""
    )
    if not geom or geom["img"]["width"] <= 0 or geom["img"]["height"] <= 0:
        raise RuntimeError(f"signinImg is not visible for click: {geom}")
    cx = geom["img"]["left"] + (remote_x / geom["remoteW"]) * geom["img"]["width"]
    cy = geom["img"]["top"] + (remote_y / geom["remoteH"]) * geom["img"]["height"]
    st = geom["stage"]
    if not (st["left"] <= cx <= st["right"] and st["top"] <= cy <= st["bottom"]):
        raise RuntimeError(f"Mapped click point ({cx:.1f}, {cy:.1f}) falls outside #signinStage {st}")

    cdp.send("Input.dispatchMouseEvent", {"type": "mouseMoved", "x": cx, "y": cy, "modifiers": 0})
    wait_modal_input_idle(cdp)

    before_down = int(cdp.eval("window.__testInputCount"))
    cdp.send(
        "Input.dispatchMouseEvent",
        {"type": "mousePressed", "x": cx, "y": cy, "button": "left", "buttons": 1, "clickCount": 1, "modifiers": 0},
    )
    wait_modal_input_idle(cdp, min_count=before_down + 1)

    before_up = int(cdp.eval("window.__testInputCount"))
    cdp.send(
        "Input.dispatchMouseEvent",
        {"type": "mouseReleased", "x": cx, "y": cy, "button": "left", "buttons": 0, "clickCount": 1, "modifiers": 0},
    )
    wait_modal_input_idle(cdp, min_count=before_up + 1)


def type_in_signin_stage(cdp: CdpClient, text: str):
    """Send real CDP keyboard events to #signinStage so host.html keydown handler forwards them."""
    focused = cdp.eval("document.activeElement === document.getElementById('signinStage')")
    if not focused:
        cdp.eval("document.getElementById('signinStage').focus()")
    for ch in text:
        if ch.isalpha():
            code = f"Key{ch.upper()}"
            vk = ord(ch.upper())
        elif ch.isdigit():
            code = f"Digit{ch}"
            vk = ord(ch)
        else:
            raise ValueError(f"Unsupported key char in type helper: {ch!r}")
        before = int(cdp.eval("window.__testInputCount"))
        cdp.send(
            "Input.dispatchKeyEvent",
            {
                "type": "keyDown",
                "key": ch,
                "code": code,
                "text": ch,
                "unmodifiedText": ch,
                "windowsVirtualKeyCode": vk,
                "nativeVirtualKeyCode": vk,
                "modifiers": 0,
            },
        )
        cdp.send(
            "Input.dispatchKeyEvent",
            {
                "type": "keyUp",
                "key": ch,
                "code": code,
                "windowsVirtualKeyCode": vk,
                "nativeVirtualKeyCode": vk,
                "modifiers": 0,
            },
        )
        wait_modal_input_idle(cdp, min_count=before + 1)


def paste_in_signin_stage(cdp: CdpClient, text: str):
    """Dispatch a real ClipboardEvent('paste') on #signinStage so host.html paste handler forwards it."""
    before = int(cdp.eval("window.__testInputCount"))
    prevented = cdp.eval(
        f"""(() => {{
          const stage = document.getElementById('signinStage');
          stage.focus();
          const dt = new DataTransfer();
          dt.setData('text/plain', {json.dumps(text)});
          const ev = new ClipboardEvent('paste', {{
            bubbles: true,
            cancelable: true,
            clipboardData: dt
          }});
          stage.dispatchEvent(ev);
          return ev.defaultPrevented;
        }})()"""
    )
    assert prevented is True, "host.html paste handler did not intercept the paste event"
    wait_modal_input_idle(cdp, min_count=before + 1)


def scan_for_leaks(ui_stdout: str, ui_stderr: str, home: Path, frame_b64_slice: str):
    """Verify no typed/pasted secrets or base64/JPEG frames leaked to stdout/stderr or home files."""
    text_markers = [
        ("main_typed_secret", MAIN_TYPED_SECRET),
        ("main_pasted_secret", MAIN_PASTED_SECRET),
        ("popup_typed_secret", POPUP_TYPED_SECRET),
        ("popup_pasted_secret", POPUP_PASTED_SECRET),
        ("jpeg_data_url", "data:image/jpeg;base64,"),
        ("jpeg_base64_header", "/9j/4AAQ"),
    ]
    if frame_b64_slice and len(frame_b64_slice) >= 24:
        text_markers.append(("captured_frame_b64_slice", frame_b64_slice))

    byte_markers = [(name, val.encode("utf-8")) for name, val in text_markers]
    byte_markers.extend(
        [
            ("raw_jpeg_jfif", b"\xff\xd8\xff\xe0"),
            ("raw_jpeg_exif", b"\xff\xd8\xff\xe1"),
        ]
    )

    leaks = []
    for label, content in (("ui_stdout", ui_stdout), ("ui_stderr", ui_stderr)):
        for name, needle in text_markers:
            if needle in content:
                leaks.append({"source": label, "kind": name})

    files_scanned = 0
    if home.exists():
        for root, _, filenames in os.walk(home):
            root_path = Path(root)
            rel_parts = root_path.relative_to(home).parts
            in_browser_profile = bool(rel_parts and rel_parts[0].startswith("browser-login-"))
            for fname in filenames:
                fpath = root_path / fname
                lower = fname.lower()
                # Inside Chromium's own kept-login profile directory, still scan any
                # .log/.txt files while skipping opaque binary profile/cache stores.
                if in_browser_profile and not (lower.endswith(".log") or lower.endswith(".txt")):
                    continue
                try:
                    data = fpath.read_bytes()
                except OSError:
                    continue
                files_scanned += 1
                rel_display = fpath.relative_to(home).as_posix()
                for name, needle_bytes in byte_markers:
                    if needle_bytes in data:
                        leaks.append({"source": f"home/{rel_display}", "kind": name})

    return {
        "ui_stdout_bytes": len(ui_stdout.encode("utf-8", errors="replace")),
        "ui_stderr_bytes": len(ui_stderr.encode("utf-8", errors="replace")),
        "home_files_scanned": files_scanned,
        "leaks": leaks,
        "all_clean": len(leaks) == 0,
    }


def main():
    if len(sys.argv) < 3:
        raise SystemExit("Usage: test-streamed-signin.py <osminiai-binary> <out-dir>")
    binary = Path(sys.argv[1]).resolve()
    out_dir = Path(sys.argv[2]).resolve()
    out_dir.mkdir(parents=True, exist_ok=True)
    home = out_dir / "home"
    home.mkdir(parents=True, exist_ok=True)
    modal_png_path = out_dir / "signin-modal.png"
    outer_profile_dir = Path(tempfile.mkdtemp(prefix="osminiai-signin-outer-"))

    bundled_browser = find_bundled_browser(binary)

    site = FakeSiteServer(("127.0.0.1", 0), FakeSiteHandler)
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
        "bundled_browser": str(bundled_browser),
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
    assert report["cli_sign_in"]["ok"], f"Unexpected CLI sign-in output: {signin_cli}"
    assert report["cli_sign_in"]["agent_refused"], "CLI host sign-in must refuse OSMINIAI_AGENT_COMMAND=1"

    # 3. Start `osminiai ui` on a local ephemeral port and capture all stdout/stderr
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
        encoding="utf-8",
        errors="replace",
    )
    ui_stdout_chunks = []
    ui_stderr_chunks = []
    stdout_thread = threading.Thread(target=drain_stream, args=(ui_proc.stdout, ui_stdout_chunks), daemon=True)
    stderr_thread = threading.Thread(target=drain_stream, args=(ui_proc.stderr, ui_stderr_chunks), daemon=True)
    stdout_thread.start()
    stderr_thread.start()

    outer_browser = None
    first_frame_b64_slice = ""

    try:
        wait_health(ui_base)

        owner_post_headers = {
            "X-Host-Key": host_key,
            "Origin": ui_base,
        }
        owner_get_headers = {
            "X-Host-Key": host_key,
        }

        # Obtain a real remote/agent feed token (without enabling remote listening)
        # so we can prove agent tokens are refused with 403 on sign-in endpoints.
        st_tok, _, tok_body = http_call(
            ui_base + "/api/companion/remote",
            method="POST",
            headers={"Origin": ui_base},
            body={"enabled": False, "rotate_token": True},
        )
        agent_token = (
            tok_body.get("token")
            if st_tok == 200 and isinstance(tok_body, dict) and tok_body.get("token")
            else "synthetic-agent-feed-token-0000"
        )

        # 4. Security checks (Requirement 3):
        #    non-owners (missing/wrong X-Host-Key), cross-origin (missing/evil Origin),
        #    and agents (agent headers, agent UA, agent Bearer token) -> all 403.
        sec = {}

        # Missing X-Host-Key across all signin endpoints
        for name, method, path, body in (
            ("missing_key_start_403", "POST", "/api/host/signin/start", {"session": "demo", "url": site_base + "/login"}),
            ("missing_key_frame_403", "GET", "/api/host/signin/frame?session_id=none", None),
            ("missing_key_input_403", "POST", "/api/host/signin/input", {"session_id": "none", "kind": "reload"}),
            ("missing_key_close_403", "POST", "/api/host/signin/close", {"session_id": "none"}),
        ):
            st, _, _ = http_call(ui_base + path, method=method, headers={"Origin": ui_base}, body=body)
            sec[name] = st == 403

        # Wrong X-Host-Key across all signin endpoints
        for name, method, path, body in (
            ("bad_key_start_403", "POST", "/api/host/signin/start", {"session": "demo", "url": site_base + "/login"}),
            ("bad_key_frame_403", "GET", "/api/host/signin/frame?session_id=none", None),
            ("bad_key_input_403", "POST", "/api/host/signin/input", {"session_id": "none", "kind": "reload"}),
            ("bad_key_close_403", "POST", "/api/host/signin/close", {"session_id": "none"}),
        ):
            st, _, _ = http_call(
                ui_base + path,
                method=method,
                headers={"Origin": ui_base, "X-Host-Key": "wrong-key"},
                body=body,
            )
            sec[name] = st == 403

        # Missing Origin on POST and evil Origin on POST + GET
        st, _, _ = http_call(
            ui_base + "/api/host/signin/start",
            method="POST",
            headers={"X-Host-Key": host_key},
            body={"session": "demo", "url": site_base + "/login"},
        )
        sec["missing_origin_post_403"] = st == 403

        for name, method, path, body in (
            ("evil_origin_start_403", "POST", "/api/host/signin/start", {"session": "demo", "url": site_base + "/login"}),
            ("evil_origin_frame_403", "GET", "/api/host/signin/frame?session_id=none", None),
            ("evil_origin_input_403", "POST", "/api/host/signin/input", {"session_id": "none", "kind": "reload"}),
            ("evil_origin_close_403", "POST", "/api/host/signin/close", {"session_id": "none"}),
        ):
            st, _, _ = http_call(
                ui_base + path,
                method=method,
                headers={"Origin": "http://evil.example", "X-Host-Key": host_key},
                body=body,
            )
            sec[name] = st == 403

        # Agent headers / User-Agent blocked even with valid owner key + Origin
        st, _, _ = http_call(
            ui_base + "/api/host/signin/start",
            method="POST",
            headers={**owner_post_headers, "X-OSminiAI-Agent": "1"},
            body={"session": "demo", "url": site_base + "/login"},
        )
        sec["agent_header_start_403"] = st == 403

        st, _, _ = http_call(
            ui_base + "/api/host/signin/frame?session_id=none",
            method="GET",
            headers={**owner_get_headers, "User-Agent": "Mozilla/5.0 OSminiAI-Agent"},
        )
        sec["agent_ua_frame_403"] = st == 403

        st, _, _ = http_call(
            ui_base + "/host",
            method="GET",
            headers={"X-OSminiAI-Agent": "1"},
        )
        sec["agent_header_host_page_403"] = st == 403

        st, _, _ = http_call(
            ui_base + "/host",
            method="GET",
            headers={"User-Agent": "Mozilla/5.0 OSminiAI-Agent"},
        )
        sec["agent_ua_host_page_403"] = st == 403

        # Agent/remote Bearer token refused on sign-in endpoints (both as Bearer and as X-Host-Key)
        st, _, _ = http_call(
            ui_base + "/api/host/signin/start",
            method="POST",
            headers={"Origin": ui_base, "Authorization": f"Bearer {agent_token}"},
            body={"session": "demo", "url": site_base + "/login"},
        )
        sec["agent_bearer_start_403"] = st == 403

        st, _, _ = http_call(
            ui_base + "/api/host/signin/frame?session_id=none",
            method="GET",
            headers={"Authorization": f"Bearer {agent_token}"},
        )
        sec["agent_bearer_frame_403"] = st == 403

        st, _, _ = http_call(
            ui_base + "/api/host/signin/start",
            method="POST",
            headers={"Origin": ui_base, "X-Host-Key": agent_token},
            body={"session": "demo", "url": site_base + "/login"},
        )
        sec["agent_token_as_host_key_403"] = st == 403

        # Verify security headers on /host and /api/host/signin/frame
        st_page, page_hdrs, _ = http_call(ui_base + "/host", method="GET")
        page_hdrs_l = {k.lower(): v for k, v in page_hdrs.items()}
        st_fr, fr_hdrs, _ = http_call(
            ui_base + "/api/host/signin/frame?session_id=none",
            method="GET",
            headers=owner_get_headers,
        )
        fr_hdrs_l = {k.lower(): v for k, v in fr_hdrs.items()}
        sec["host_page_security_headers"] = (
            st_page == 200
            and page_hdrs_l.get("x-frame-options", "").upper() == "DENY"
            and "no-store" in page_hdrs_l.get("cache-control", "").lower()
        )
        sec["signin_api_security_headers"] = (
            st_fr == 200
            and fr_hdrs_l.get("x-frame-options", "").upper() == "DENY"
            and "no-store" in fr_hdrs_l.get("cache-control", "").lower()
        )

        report["security"] = sec
        assert all(sec.values()), f"Security check failed: {sec}"

        # 5. Requirement 1: Drive the REAL dashboard /host modal UI in the packaged
        #    bundled osminibrowser/headless_shell via CDP on an isolated temp profile.
        outer_browser = OuterHeadlessBrowser(bundled_browser, outer_profile_dir, viewport=(1440, 1200))
        cdp = outer_browser.start()
        cdp.send("Page.navigate", {"url": f"{ui_base}/host"})
        cdp.wait_for(
            "document.readyState === 'complete' && !!document.getElementById('key') && !!document.getElementById('refresh')",
            timeout=20.0,
            label="/host page load",
        )

        # Install a passive integer counter around fetch('/api/host/signin/input') so every
        # dispatched modal click/key/paste waits deterministically for its HTTP round-trip.
        cdp.eval(
            """(() => {
              if (window.__testFetchHooked) return;
              window.__testFetchHooked = true;
              window.__testInFlightInputs = 0;
              window.__testInputCount = 0;
              const orig = window.fetch.bind(window);
              window.fetch = function(url, init) {
                const isInput = typeof url === 'string' && url.includes('/api/host/signin/input');
                if (isInput) window.__testInFlightInputs++;
                return orig(url, init).finally(() => {
                  if (isInput) {
                    window.__testInFlightInputs--;
                    window.__testInputCount++;
                  }
                });
              };
            })()"""
        )

        # Unlock /host with the owner dashboard key and click Unlock / refresh
        cdp.eval(
            f"""(() => {{
              const k = document.getElementById('key');
              k.value = {json.dumps(host_key)};
              k.dispatchEvent(new Event('input', {{ bubbles: true }}));
            }})()"""
        )
        cdp.click_element("document.getElementById('refresh')", label="Unlock / refresh button")
        cdp.wait_for(
            "!document.querySelector('main').hidden && document.getElementById('logins').textContent.includes('demo')",
            timeout=15.0,
            label="unlocked Host settings with kept-login session 'demo'",
        )

        # Click the real "Sign in" button on the 'demo' kept-login session row
        signin_row_btn_expr = """(() => {
          const rows = Array.from(document.querySelectorAll('#logins pre'));
          const row = rows.find(r => (r.firstChild?.textContent || r.textContent || '').trim().startsWith('demo'));
          if (!row) return null;
          return Array.from(row.querySelectorAll('button')).find(b => b.textContent.trim() === 'Sign in') || null;
        })()"""
        cdp.click_element(signin_row_btn_expr, label="Sign in button on demo session row")
        cdp.wait_for(
            "!document.getElementById('signinModal').hidden && document.getElementById('signinTitle').textContent.includes('demo')",
            timeout=10.0,
            label="open Sign in modal",
        )

        # Enter the local fake login URL in the modal URL bar and click Open
        login_url = site_base + "/login"
        cdp.eval(
            f"""(() => {{
              const inp = document.getElementById('signinGoUrl');
              inp.focus();
              inp.value = {json.dumps(login_url)};
              inp.dispatchEvent(new Event('input', {{ bubbles: true }}));
            }})()"""
        )
        cdp.click_element("document.getElementById('signinOpenBtn')", label="Open button in modal")

        # Wait for the live streamed <img> JPEG frame to render inside the modal
        cdp.wait_for(
            """(() => {
              const img = document.getElementById('signinImg');
              const cur = document.getElementById('signinGoUrl');
              return Boolean(
                signin.sessionId
                && cur && cur.value.includes('/login')
                && img && !img.hidden && img.complete
                && img.naturalWidth > 0 && img.naturalHeight > 0
                && img.src.startsWith('data:image/jpeg;base64,')
              );
            })()""",
            timeout=30.0,
            label="live streamed JPEG frame inside modal",
        )

        # Let Chromium paint the decoded JPEG frame before capturing the screenshot
        cdp.eval("new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)))")
        time.sleep(0.35)

        # Verify modal DOM elements: URL bar, buttons, honest headless note, live <img> frame
        modal_check = cdp.eval(
            """(() => {
              const vis = el => {
                if (!el || el.hidden) return false;
                const r = el.getBoundingClientRect();
                return r.width > 0 && r.height > 0;
              };
              const img = document.getElementById('signinImg');
              const note = document.querySelector('.signin-note');
              const cur = document.getElementById('signinGoUrl');
              const go = document.getElementById('signinGoUrl');
              const back = document.getElementById('signinBack');
              const reload = document.getElementById('signinReload');
              const openBtn = document.getElementById('signinOpenBtn');
              const done = document.getElementById('signinDone');
              const imgRect = img.getBoundingClientRect();
              const prefix = 'data:image/jpeg;base64,';
              const b64 = img.src.startsWith(prefix) ? img.src.slice(prefix.length) : '';
              return {
                title: document.getElementById('signinTitle').textContent,
                url_bar_visible: vis(go) && vis(cur) && cur.readOnly === false && !cur.disabled,
                current_url_has_login: cur.value.includes('/login'),
                buttons_visible: vis(back) && vis(reload) && vis(openBtn) && vis(done),
                controls_enabled: !back.disabled && !reload.disabled && !done.disabled,
                honest_note_visible: vis(note) && (note.textContent || '').toLowerCase().includes('sign in here'),
                img_visible: vis(img) && imgRect.width >= 400 && imgRect.height >= 250,
                img_natural_dims: [img.naturalWidth, img.naturalHeight],
                img_rendered_dims: [Math.round(imgRect.width), Math.round(imgRect.height)],
                frame_b64_len: b64.length,
                frame_b64_slice: b64.slice(24, 64),
                frame_b64_head: b64.slice(0, 12)
              };
            })()"""
        )
        # Validate decoded JPEG header from the live <img> without keeping raw bytes in report
        head_raw = base64.b64decode(modal_check["frame_b64_head"])
        got_valid_jpeg = head_raw[:3] == b"\xff\xd8\xff" and modal_check["frame_b64_len"] > 600
        first_frame_b64_slice = modal_check["frame_b64_slice"]

        # Capture real PNG screenshot of the open modal (signin-modal.png)
        shot_res = cdp.send("Page.captureScreenshot", {"format": "png"}, timeout=30.0)
        png_bytes = base64.b64decode(shot_res["data"])
        modal_png_path.write_bytes(png_bytes)
        png_size, png_w, png_h, png_colors = inspect_png(modal_png_path)

        report["modal_ui"] = {
            "title": modal_check["title"],
            "url_bar_visible": modal_check["url_bar_visible"],
            "current_url_has_login": modal_check["current_url_has_login"],
            "buttons_visible": modal_check["buttons_visible"],
            "controls_enabled": modal_check["controls_enabled"],
            "honest_note_visible": modal_check["honest_note_visible"],
            "img_visible": modal_check["img_visible"],
            "img_natural_dims": modal_check["img_natural_dims"],
            "img_rendered_dims": modal_check["img_rendered_dims"],
            "got_valid_jpeg_frame": got_valid_jpeg,
            "screenshot_file": modal_png_path.name,
            "screenshot_bytes": png_size,
            "screenshot_dims": [png_w, png_h],
            "screenshot_distinct_colors": png_colors,
            "screenshot_valid": png_size > 10_000 and png_w >= 1000 and png_h >= 700 and png_colors >= 20,
        }
        assert modal_check["url_bar_visible"], f"Modal URL bar check failed: {report['modal_ui']}"
        assert modal_check["buttons_visible"] and modal_check["controls_enabled"], f"Modal buttons failed: {report['modal_ui']}"
        assert modal_check["honest_note_visible"], f"Honest headless note missing: {report['modal_ui']}"
        assert modal_check["img_visible"] and got_valid_jpeg, f"Streamed JPEG frame failed: {report['modal_ui']}"
        assert report["modal_ui"]["screenshot_valid"], f"signin-modal.png validation failed: {report['modal_ui']}"

        # 6. Drive REAL modal input events on the main login page:
        #    click #user -> keydown type -> paste -> click "Sign in with popup"
        click_in_signin_stage(cdp, 260, 154)
        type_in_signin_stage(cdp, MAIN_TYPED_SECRET)
        paste_in_signin_stage(cdp, MAIN_PASTED_SECRET)
        click_in_signin_stage(cdp, 220, 237)

        # Wait for the popup target (/popup-login) to open and take over the stream
        cdp.wait_for(
            "document.getElementById('signinGoUrl').value.includes('/popup-login')",
            timeout=20.0,
            label="stream switch to /popup-login popup",
        )
        # Allow popup DOM & seed frame to settle
        time.sleep(0.6)
        cdp.wait_for(
            "!document.getElementById('signinImg').hidden && document.getElementById('signinImg').naturalWidth > 0",
            timeout=10.0,
            label="popup JPEG frame",
        )
        popup_img_src = cdp.eval("document.getElementById('signinImg').src")

        with site.state_lock:
            main_input_matched = site.state["main_input_matched"]
            popup_opened = site.state["popup_opened"]
        assert main_input_matched, f"Main login page did not receive exact typed+pasted input (len={site.state['main_input_len']})"
        assert popup_opened, "Popup URL /popup-login was never requested"

        # 7. Drive REAL modal input events inside the popup:
        #    click #popupSecret -> keydown type -> paste secret -> click #popupSubmit
        click_in_signin_stage(cdp, 290, 154)
        type_in_signin_stage(cdp, POPUP_TYPED_SECRET)
        paste_in_signin_stage(cdp, POPUP_PASTED_SECRET)
        click_in_signin_stage(cdp, 240, 237)

        # Verify popup authenticated, called window.close(), and stream returned cleanly to opener (/login)
        cdp.wait_for(
            "document.getElementById('signinGoUrl').value.includes('/login')",
            timeout=20.0,
            label="stream return to opener (/login) after popup window.close()",
        )
        cdp.wait_for(
            """(() => {
              const img = document.getElementById('signinImg');
              return Boolean(img && !img.hidden && img.complete && img.naturalWidth > 0);
            })()""",
            timeout=10.0,
            label="live opener JPEG frame after popup close",
        )
        # Wait briefly for a post-close opener frame to differ from the last popup frame
        opener_frame_refreshed = False
        deadline = time.monotonic() + 8.0
        while time.monotonic() < deadline:
            cur_src = cdp.eval("document.getElementById('signinImg').src")
            if cur_src and cur_src != popup_img_src:
                opener_frame_refreshed = True
                break
            time.sleep(0.2)

        with site.state_lock:
            popup_secret_matched = site.state["popup_secret_matched"]
        assert popup_secret_matched, f"Popup did not receive exact typed+pasted secret (len={site.state['popup_secret_len']})"

        # 8. Exercise modal URL navigation (Go), Reload button, and Back button
        dashboard_url = site_base + "/dashboard"
        cdp.eval(
            f"""(() => {{
              const inp = document.getElementById('signinGoUrl');
              inp.focus();
              inp.value = {json.dumps(dashboard_url)};
              inp.dispatchEvent(new Event('input', {{ bubbles: true }}));
            }})()"""
        )
        cdp.click_element("document.getElementById('signinOpenBtn')", label="Go button in modal")
        cdp.wait_for(
            "document.getElementById('signinGoUrl').value.endsWith('/dashboard')",
            timeout=15.0,
            label="modal navigation to /dashboard",
        )
        # The editable address bar changes before the browser request reaches the site.
        deadline = time.monotonic() + 10.0
        while True:
            with site.state_lock:
                dashboard_cookie_seen = site.state["dashboard_cookie_seen"]
            if dashboard_cookie_seen or time.monotonic() >= deadline:
                break
            time.sleep(0.1)

        before_reload = int(cdp.eval("window.__testInputCount"))
        cdp.click_element("document.getElementById('signinReload')", label="Reload button in modal")
        wait_modal_input_idle(cdp, min_count=before_reload + 1)

        before_back = int(cdp.eval("window.__testInputCount"))
        cdp.click_element("document.getElementById('signinBack')", label="Back button in modal")
        wait_modal_input_idle(cdp, min_count=before_back + 1)
        cdp.wait_for(
            "document.getElementById('signinGoUrl').value.endsWith('/login')",
            timeout=15.0,
            label="modal Back navigation to /login",
        )

        report["modal_interaction"] = {
            "main_click_type_paste_matched": main_input_matched,
            "popup_opened": popup_opened,
            "popup_click_type_paste_matched": popup_secret_matched,
            "returned_to_opener_after_popup_close": True,
            "opener_frame_refreshed": opener_frame_refreshed,
            "dashboard_cookie_seen_in_session": dashboard_cookie_seen,
            "modal_reload_and_back_ok": True,
            "total_modal_input_calls": int(cdp.eval("window.__testInputCount")),
        }
        assert dashboard_cookie_seen, "Persistent cookie from popup was not sent to /dashboard inside sign-in browser"
        assert opener_frame_refreshed, "Streamed opener frame did not refresh after popup window.close()"

        # 9. Requirement 2: Clean close via clicking real "Done signing in" button
        active_sid = cdp.eval("signin.sessionId")
        assert active_sid, "Expected active signin.sessionId before closing"
        cdp.click_element("document.getElementById('signinDone')", label="Done signing in button")
        cdp.wait_for(
            "document.getElementById('signinModal').hidden === true",
            timeout=10.0,
            label="modal hidden after clicking Done signing in",
        )

        # Wait until /api/host/signin/close finishes Browser.close and releases ProfileLease
        inactive_after_close = False
        deadline = time.monotonic() + 25.0
        while time.monotonic() < deadline:
            st, _, after_close = http_call(
                f"{ui_base}/api/host/signin/frame?session_id={urllib.parse.quote(active_sid)}",
                method="GET",
                headers=owner_get_headers,
            )
            if st == 200 and isinstance(after_close, dict) and after_close.get("active") is False:
                inactive_after_close = True
                break
            time.sleep(0.2)
        report["close"] = {
            "closed_via_done_button": True,
            "inactive_after_close": inactive_after_close,
        }
        assert inactive_after_close, "Sign-in session did not become inactive after clicking Done signing in"

        # Stop the outer sign in here cleanly before subsequent CLI jobs
        outer_browser.stop()
        outer_browser = None

        # 10. Requirement 2 (cont.): Run a later headless_browser_dump_dom job on session 'demo'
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
        assert survived, f"Persistent cookie did not survive into later headless_browser_dump_dom job (binary={dump1.get('binary')})"

        # Pre-forget-logins home leak check (while kept-login profile still exists on disk)
        pre_forget_leaks = scan_for_leaks("", "", home, first_frame_b64_slice)

        # 11. Forget logins and confirm the persistent cookie is cleared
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

        # 12. Requirement 4: Stop osminiai ui cleanly and prove NO keystrokes, pasted
        #     secrets, or base64/JPEG frames appeared in ui stdout/stderr or home files.
        ui_proc.terminate()
        try:
            ui_proc.wait(timeout=10)
        except Exception:
            ui_proc.kill()
            ui_proc.wait(timeout=5)
        stdout_thread.join(timeout=5)
        stderr_thread.join(timeout=5)

        ui_stdout = "".join(ui_stdout_chunks)
        ui_stderr = "".join(ui_stderr_chunks)
        post_leaks = scan_for_leaks(ui_stdout, ui_stderr, home, first_frame_b64_slice)
        all_leaks = pre_forget_leaks["leaks"] + post_leaks["leaks"]
        report["no_secret_leakage"] = {
            "ui_stdout_bytes": post_leaks["ui_stdout_bytes"],
            "ui_stderr_bytes": post_leaks["ui_stderr_bytes"],
            "pre_forget_home_files_scanned": pre_forget_leaks["home_files_scanned"],
            "post_shutdown_home_files_scanned": post_leaks["home_files_scanned"],
            "leaks_found": all_leaks,
            "all_clean": len(all_leaks) == 0,
        }
        assert report["no_secret_leakage"]["all_clean"], f"Secret or frame leak detected: {all_leaks}"

        report["ok"] = True
    finally:
        if outer_browser is not None:
            outer_browser.stop()
        if ui_proc.poll() is None:
            ui_proc.terminate()
            try:
                ui_proc.wait(timeout=10)
            except Exception:
                ui_proc.kill()
                ui_proc.wait(timeout=5)
        stdout_thread.join(timeout=2)
        stderr_thread.join(timeout=2)
        site.shutdown()
        shutil.rmtree(outer_profile_dir, ignore_errors=True)
        (out_dir / "signin-e2e-report.json").write_text(json.dumps(report, indent=2), encoding="utf-8")
        print(json.dumps(report, indent=2))

    ok = (
        report.get("ok") is True
        and report["cli_sign_in"]["ok"]
        and report["cli_sign_in"]["agent_refused"]
        and all(report["security"].values())
        and report["modal_ui"]["url_bar_visible"]
        and report["modal_ui"]["buttons_visible"]
        and report["modal_ui"]["honest_note_visible"]
        and report["modal_ui"]["got_valid_jpeg_frame"]
        and report["modal_ui"]["screenshot_valid"]
        and report["modal_interaction"]["main_click_type_paste_matched"]
        and report["modal_interaction"]["popup_opened"]
        and report["modal_interaction"]["popup_click_type_paste_matched"]
        and report["modal_interaction"]["returned_to_opener_after_popup_close"]
        and report["modal_interaction"]["opener_frame_refreshed"]
        and report["modal_interaction"]["dashboard_cookie_seen_in_session"]
        and report["close"]["inactive_after_close"]
        and report["later_job"]["persistent_cookie_survived"]
        and report["forget_logins"]["cookie_cleared"]
        and report["no_secret_leakage"]["all_clean"]
    )
    sys.exit(0 if ok else 1)


if __name__ == "__main__":
    main()
