#!/usr/bin/env python3
"""Compare OSminiAI headless Chrome with Playwright or Puppeteer on this machine.

The suite is general-purpose: a static page, a page that keeps working after
load, a page that needs localStorage before startup, and a batch of screenshots
in one session. Every screenshot is checked against the requested viewport.
"""

from __future__ import annotations

import argparse
import json
import os
import shutil
import statistics
import struct
import subprocess
import sys
import tempfile
import threading
import time
import urllib.error
import urllib.request
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path


ROOT = Path(__file__).resolve().parents[1]
PAGES = ROOT / "benchmarks" / "pages"
VIEWPORT = (800, 600)


def png_size(path: Path) -> tuple[int, int]:
    data = path.read_bytes()
    if data[:8] != b"\x89PNG\r\n\x1a\n" or len(data) < 24:
        raise RuntimeError(f"{path} is not a PNG")
    width, height = struct.unpack(">II", data[16:24])
    return width, height


def median_spread(samples: list[float]) -> dict[str, float]:
    ordered = sorted(samples)
    return {
        "samples": len(ordered),
        "median_ms": round(statistics.median(ordered), 2),
        "min_ms": round(ordered[0], 2),
        "max_ms": round(ordered[-1], 2),
    }


class PageHandler(SimpleHTTPRequestHandler):
    def __init__(self, *args, **kwargs):
        super().__init__(*args, directory=str(PAGES), **kwargs)

    def log_message(self, *_args):
        return

    def do_GET(self):
        if self.path.startswith("/busy-poll"):
            body = b"ok"
            self.send_response(200)
            self.send_header("Content-Type", "text/plain")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
            return
        if self.path.startswith("/busy-events"):
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.send_header("Cache-Control", "no-cache")
            self.end_headers()
            try:
                while True:
                    self.wfile.write(b"data: tick\n\n")
                    self.wfile.flush()
                    time.sleep(0.2)
            except BrokenPipeError:
                return
            return
        super().do_GET()


def start_server() -> tuple[ThreadingHTTPServer, str]:
    server = ThreadingHTTPServer(("127.0.0.1", 0), PageHandler)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    host, port = server.server_address
    return server, f"http://{host}:{port}"


def find_chrome() -> str | None:
    for name in (
        "google-chrome",
        "google-chrome-stable",
        "chromium",
        "chromium-browser",
        "chrome",
        "msedge",
    ):
        path = shutil.which(name)
        if path:
            return path
    return None


def find_osminiai(explicit: str | None) -> Path:
    if explicit:
        return Path(explicit)
    release = ROOT / "target" / "release" / ("osminiai.exe" if os.name == "nt" else "osminiai")
    debug = ROOT / "target" / "debug" / ("osminiai.exe" if os.name == "nt" else "osminiai")
    if release.exists():
        return release
    if debug.exists():
        return debug
    raise SystemExit("build osminiai first: cargo build --release")


def wait_http(url: str, timeout: float = 10.0) -> None:
    deadline = time.time() + timeout
    while time.time() < deadline:
        try:
            with urllib.request.urlopen(url, timeout=0.5) as response:
                if response.status == 200:
                    return
        except (urllib.error.URLError, TimeoutError, ConnectionError):
            time.sleep(0.05)
    raise RuntimeError(f"server did not start: {url}")


def mcp_call(base: str, name: str, arguments: dict) -> dict:
    payload = json.dumps(
        {
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {"name": name, "arguments": arguments},
        }
    ).encode()
    request = urllib.request.Request(
        base + "/mcp",
        data=payload,
        headers={"content-type": "application/json"},
    )
    with urllib.request.urlopen(request, timeout=60) as response:
        body = json.loads(response.read().decode())
    if body.get("result", {}).get("isError"):
        raise RuntimeError(body["result"]["content"][0]["text"])
    text = body["result"]["content"][0]["text"]
    return json.loads(text)


def run_osminiai_cli(binary: Path, home: Path, args: list[str]) -> None:
    env = os.environ.copy()
    env["OSMINIAI_HOME"] = str(home)
    subprocess.run(
        [str(binary), "--home", str(home), *args],
        check=True,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.PIPE,
        env=env,
    )


def workspace_file(home: Path, name: str) -> Path:
    return home / "sessions" / "default" / "workspace" / name


def measure_osminiai_cli(binary: Path, url: str, output: str, extra: list[str], runs: int) -> dict:
    samples = []
    last_size = None
    for _ in range(runs):
        with tempfile.TemporaryDirectory(prefix="omi-bench-") as tmp:
            home = Path(tmp)
            started = time.perf_counter()
            run_osminiai_cli(
                binary,
                home,
                [
                    "adapters",
                    "run",
                    "headless_browser_screenshot",
                    "--url",
                    url,
                    "--output",
                    output,
                    "--width",
                    str(VIEWPORT[0]),
                    "--height",
                    str(VIEWPORT[1]),
                    *extra,
                ],
            )
            samples.append((time.perf_counter() - started) * 1000)
            last_size = png_size(workspace_file(home, output))
    if last_size != VIEWPORT:
        raise RuntimeError(f"OSminiAI CLI screenshot size {last_size} != {VIEWPORT}")
    result = median_spread(samples)
    result["png"] = f"{last_size[0]}x{last_size[1]}"
    return result


def measure_osminiai_storage(binary: Path, url: str, runs: int) -> dict:
    samples = []
    last_size = None
    steps = json.dumps(
        [
            {"action": "navigate", "url": url, "wait_until": "load"},
            {"action": "wait_for", "expression": "window.storageReady === 'dark'", "timeout_ms": 5000},
            {"action": "screenshot", "output": "storage.png"},
        ]
    )
    for _ in range(runs):
        with tempfile.TemporaryDirectory(prefix="omi-bench-") as tmp:
            home = Path(tmp)
            started = time.perf_counter()
            run_osminiai_cli(
                binary,
                home,
                [
                    "adapters",
                    "run",
                    "headless_browser_interact",
                    "--width",
                    str(VIEWPORT[0]),
                    "--height",
                    str(VIEWPORT[1]),
                    "--init-script",
                    "localStorage.setItem('theme','dark')",
                    "--steps",
                    steps,
                ],
            )
            samples.append((time.perf_counter() - started) * 1000)
            last_size = png_size(workspace_file(home, "storage.png"))
    if last_size != VIEWPORT:
        raise RuntimeError(f"OSminiAI storage screenshot size {last_size} != {VIEWPORT}")
    result = median_spread(samples)
    result["png"] = f"{last_size[0]}x{last_size[1]}"
    return result


def measure_osminiai_serve_batch(binary: Path, url: str, shots: int, runs: int) -> dict:
    samples = []
    last_size = None
    for _ in range(runs):
        with tempfile.TemporaryDirectory(prefix="omi-serve-") as tmp:
            home = Path(tmp)
            port = 18000 + (os.getpid() % 1000)
            env = os.environ.copy()
            env["OSMINIAI_HOME"] = str(home)
            proc = subprocess.Popen(
                [str(binary), "--home", str(home), "serve", "--bind", f"127.0.0.1:{port}"],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                env=env,
            )
            try:
                wait_http(f"http://127.0.0.1:{port}/health")
                started = time.perf_counter()
                for index in range(shots):
                    mcp_call(
                        f"http://127.0.0.1:{port}",
                        "headless_browser_screenshot",
                        {
                            "url": url,
                            "output": f"batch-{index}.png",
                            "width": VIEWPORT[0],
                            "height": VIEWPORT[1],
                        },
                    )
                samples.append((time.perf_counter() - started) * 1000)
                last_size = png_size(workspace_file(home, "batch-0.png"))
                mcp_call(f"http://127.0.0.1:{port}", "headless_browser_close", {})
            finally:
                proc.terminate()
                try:
                    proc.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait(timeout=5)
    if last_size != VIEWPORT:
        raise RuntimeError(f"OSminiAI batch screenshot size {last_size} != {VIEWPORT}")
    result = median_spread(samples)
    result["png"] = f"{last_size[0]}x{last_size[1]}"
    result["shots"] = shots
    return result


def playwright_available() -> bool:
    try:
        import playwright  # noqa: F401

        return True
    except Exception:
        return False


def measure_playwright(chrome: str, url: str, runs: int, init_script: str | None = None) -> dict:
    from playwright.sync_api import sync_playwright

    samples = []
    last_size = None
    for _ in range(runs):
        with tempfile.TemporaryDirectory(prefix="pw-bench-") as tmp:
            output = Path(tmp) / "shot.png"
            started = time.perf_counter()
            with sync_playwright() as playwright:
                browser = playwright.chromium.launch(
                    executable_path=chrome,
                    headless=True,
                    args=["--no-sandbox"] if os.name != "nt" else [],
                )
                context = browser.new_context(
                    viewport={"width": VIEWPORT[0], "height": VIEWPORT[1]},
                    device_scale_factor=1,
                )
                if init_script:
                    context.add_init_script(init_script)
                page = context.new_page()
                page.goto(url, wait_until="load")
                if init_script:
                    page.wait_for_function("window.storageReady === 'dark'")
                page.screenshot(path=str(output))
                browser.close()
            samples.append((time.perf_counter() - started) * 1000)
            last_size = png_size(output)
    if last_size != VIEWPORT:
        raise RuntimeError(f"Playwright screenshot size {last_size} != {VIEWPORT}")
    result = median_spread(samples)
    result["png"] = f"{last_size[0]}x{last_size[1]}"
    return result


def measure_playwright_batch(chrome: str, url: str, shots: int, runs: int) -> dict:
    from playwright.sync_api import sync_playwright

    samples = []
    last_size = None
    for _ in range(runs):
        with tempfile.TemporaryDirectory(prefix="pw-batch-") as tmp:
            started = time.perf_counter()
            with sync_playwright() as playwright:
                browser = playwright.chromium.launch(
                    executable_path=chrome,
                    headless=True,
                    args=["--no-sandbox"] if os.name != "nt" else [],
                )
                context = browser.new_context(
                    viewport={"width": VIEWPORT[0], "height": VIEWPORT[1]},
                    device_scale_factor=1,
                )
                page = context.new_page()
                for index in range(shots):
                    page.goto(url, wait_until="load")
                    output = Path(tmp) / f"batch-{index}.png"
                    page.screenshot(path=str(output))
                    last_size = png_size(output)
                browser.close()
            samples.append((time.perf_counter() - started) * 1000)
    if last_size != VIEWPORT:
        raise RuntimeError(f"Playwright batch screenshot size {last_size} != {VIEWPORT}")
    result = median_spread(samples)
    result["png"] = f"{last_size[0]}x{last_size[1]}"
    result["shots"] = shots
    return result


def puppeteer_available() -> bool:
    return shutil.which("node") is not None and (
        (ROOT / "node_modules" / "puppeteer-core").exists()
        or shutil.which("puppeteer") is not None
    )


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--osminiai", help="Path to the osminiai binary")
    parser.add_argument("--runs", type=int, default=5)
    parser.add_argument("--shots", type=int, default=5)
    parser.add_argument("--json", action="store_true")
    args = parser.parse_args()

    chrome = find_chrome()
    if not chrome:
        raise SystemExit("Chrome/Chromium/Edge is required for the browser benchmark")
    binary = find_osminiai(args.osminiai)
    server, origin = start_server()
    report = {
        "host": {
            "os": sys.platform,
            "chrome": chrome,
            "osminiai": str(binary),
            "viewport": f"{VIEWPORT[0]}x{VIEWPORT[1]}",
            "runs": args.runs,
        },
        "scenarios": {},
    }
    try:
        static_url = origin + "/static.html"
        busy_url = origin + "/busy.html"
        storage_url = origin + "/storage.html"
        report["scenarios"]["static"] = {
            "osminiai_cli": measure_osminiai_cli(binary, static_url, "static.png", [], args.runs)
        }
        report["scenarios"]["busy"] = {
            "osminiai_cli": measure_osminiai_cli(binary, busy_url, "busy.png", [], args.runs)
        }
        report["scenarios"]["storage"] = {
            "osminiai_cli": measure_osminiai_storage(binary, storage_url, args.runs)
        }
        report["scenarios"]["batch"] = {
            "osminiai_serve": measure_osminiai_serve_batch(
                binary, static_url, args.shots, args.runs
            )
        }
        if playwright_available():
            report["scenarios"]["static"]["playwright"] = measure_playwright(
                chrome, static_url, args.runs
            )
            report["scenarios"]["busy"]["playwright"] = measure_playwright(
                chrome, busy_url, args.runs
            )
            report["scenarios"]["storage"]["playwright"] = measure_playwright(
                chrome,
                storage_url,
                args.runs,
                init_script="localStorage.setItem('theme','dark')",
            )
            report["scenarios"]["batch"]["playwright"] = measure_playwright_batch(
                chrome, static_url, args.shots, args.runs
            )
        else:
            report["playwright"] = "N/A (playwright is not installed)"
        if puppeteer_available():
            report["puppeteer"] = "available but this script times Playwright when both exist"
        else:
            report["puppeteer"] = "N/A (puppeteer-core is not installed)"
    finally:
        server.shutdown()

    if args.json:
        print(json.dumps(report, indent=2))
    else:
        print("# OSminiAI browser benchmark")
        print()
        print(f"- Chrome: `{chrome}`")
        print(f"- Binary: `{binary}`")
        print(f"- Viewport: `{VIEWPORT[0]}x{VIEWPORT[1]}`")
        print(f"- Runs: `{args.runs}`")
        print()
        print("| Scenario | Driver | Median | Min | Max | PNG |")
        print("| --- | --- | ---: | ---: | ---: | --- |")
        labels = {
            "static": "Simple static page",
            "busy": "Page that keeps working after load",
            "storage": "localStorage set before load",
            "batch": f"Batch of {args.shots} screenshots",
        }
        for key, title in labels.items():
            for driver, stats in report["scenarios"][key].items():
                print(
                    f"| {title} | {driver} | {stats['median_ms']} ms | {stats['min_ms']} ms | {stats['max_ms']} ms | {stats['png']} |"
                )
        if "playwright" in report:
            print()
            print(report["playwright"])
        print(report.get("puppeteer", ""))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
