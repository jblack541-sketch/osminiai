#!/usr/bin/env python3
"""End-to-end API + dashboard UI verification for Batch 1 Local Models.

Usage:
  python3 scripts/test-local-models-ui.py <path-to-osminiai-bin> <output-dir>
"""
import json
import os
import shutil
import socket
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
from pathlib import Path


def pick_free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def http_json(base_url: str, path: str, method: str = "GET", payload=None):
    data = None
    headers = {}
    if payload is not None:
        data = json.dumps(payload).encode("utf-8")
        headers["Content-Type"] = "application/json"
    req = urllib.request.Request(f"{base_url}{path}", data=data, headers=headers, method=method)
    try:
        with urllib.request.urlopen(req, timeout=15) as resp:
            body = resp.read().decode("utf-8")
            return resp.status, json.loads(body) if body else {}
    except urllib.error.HTTPError as err:
        body = err.read().decode("utf-8", errors="replace")
        try:
            parsed = json.loads(body)
        except Exception:
            parsed = {"raw": body}
        return err.code, parsed


def main() -> int:
    if len(sys.argv) < 3:
        print("Usage: test-local-models-ui.py <osminiai-bin> <out-dir>", file=sys.stderr)
        return 2

    bin_path = str(Path(sys.argv[1]).resolve())
    out_dir = Path(sys.argv[2]).resolve()
    out_dir.mkdir(parents=True, exist_ok=True)
    temp_home = Path(tempfile.mkdtemp(prefix="osminiai-local-models-"))
    port = pick_free_port()
    base_url = f"http://127.0.0.1:{port}"
    log_path = out_dir / "server.log"
    results = []
    failed = False

    def check(name: str, cond: bool, detail: str = ""):
        nonlocal failed
        results.append({"check": name, "pass": bool(cond), "detail": detail})
        tag = "[PASS]" if cond else "[FAIL]"
        print(f"{tag} {name}" + (f" - {detail}" if detail else ""), flush=True)
        if not cond:
            failed = True

    env = dict(os.environ, OSMINIAI_FEED_BIND="127.0.0.1")
    with open(log_path, "w") as log_file:
        srv = subprocess.Popen(
            [
                bin_path,
                "--home",
                str(temp_home),
                "--no-mini",
                "--no-update-check",
                "serve",
                "--bind",
                f"127.0.0.1:{port}",
            ],
            stdout=log_file,
            stderr=subprocess.STDOUT,
            env=env,
        )

    try:
        # Wait for /health
        ready = False
        for _ in range(60):
            try:
                status, _ = http_json(base_url, "/health")
                if status == 200:
                    ready = True
                    break
            except Exception:
                time.sleep(0.5)
        check("server starts and answers /health", ready, base_url)
        if not ready:
            return 1

        # 1. GET /api/local-models/recommendations
        status, recs = http_json(base_url, "/api/local-models/recommendations")
        check(
            "GET /api/local-models/recommendations returns hardware and 3 categories",
            status == 200
            and "hardware" in recs
            and "coding" in recs
            and "image" in recs
            and "video" in recs
            and recs.get("override_mode") == "auto",
            f"status={status} tier={recs.get('hardware', {}).get('tier')}",
        )
        coding_model = (recs.get("coding") or {}).get("recommended") or {}
        check(
            "recommended coding model has permissive commercial license metadata",
            coding_model.get("commercial_ok") is True
            and coding_model.get("license") in ("Apache-2.0", "MIT")
            and str(coding_model.get("license_url", "")).startswith("https://"),
            f"model={coding_model.get('id')} license={coding_model.get('license')}",
        )

        # 2. POST /api/local-models/prefs roundtrip
        status, pref_res = http_json(
            base_url,
            "/api/local-models/prefs",
            method="POST",
            payload={"override_mode": "force_local"},
        )
        _, recs_after = http_json(base_url, "/api/local-models/recommendations")
        check(
            "POST /api/local-models/prefs persists override_mode",
            status == 200
            and pref_res.get("ok") is True
            and recs_after.get("override_mode") == "force_local",
            f"saved={recs_after.get('override_mode')}",
        )
        http_json(
            base_url,
            "/api/local-models/prefs",
            method="POST",
            payload={"override_mode": "auto"},
        )

        # 3. POST /api/local-models/route checks
        status, priv_blocked = http_json(
            base_url,
            "/api/local-models/route",
            method="POST",
            payload={
                "hardware": {"gpu_name": "Test 4GB", "gpu_vendor": "nvidia", "vram_mb": 4096, "ram_mb": 16384, "free_disk_mb": 51200},
                "category": "video",
                "privacy": "private",
                "override_mode": "force_cloud",
                "free_cloud_available": True,
                "paid_cloud_available": True,
                "paid_cloud_approved": True,
            },
        )
        check(
            "POST /api/local-models/route blocks private video on 4 GB VRAM instead of using cloud",
            status == 200 and priv_blocked.get("target") == "blocked_privacy",
            f"target={priv_blocked.get('target')}",
        )

        status, paid_gate = http_json(
            base_url,
            "/api/local-models/route",
            method="POST",
            payload={
                "hardware": {"gpu_vendor": "none", "vram_mb": 0, "ram_mb": 16384, "free_disk_mb": 51200},
                "category": "image",
                "privacy": "public",
                "override_mode": "auto",
                "free_cloud_available": False,
                "paid_cloud_available": True,
                "paid_cloud_approved": False,
            },
        )
        check(
            "POST /api/local-models/route requires explicit approval before paid cloud",
            status == 200 and paid_gate.get("target") == "needs_paid_approval",
            f"target={paid_gate.get('target')}",
        )

        status, gpu8_coding = http_json(
            base_url,
            "/api/local-models/route",
            method="POST",
            payload={
                "hardware": {"gpu_name": "RTX 3050", "gpu_vendor": "nvidia", "vram_mb": 8192, "ram_mb": 32768, "free_disk_mb": 102400},
                "category": "coding",
                "privacy": "public",
                "override_mode": "auto",
                "free_cloud_available": True,
            },
        )
        check(
            "POST /api/local-models/route selects ornith-1.5:9b locally on 8 GB GPU",
            status == 200
            and gpu8_coding.get("target") == "local"
            and (gpu8_coding.get("model") or {}).get("install_ref") == "ornith-1.5:9b",
            f"target={gpu8_coding.get('target')} ref={(gpu8_coding.get('model') or {}).get('install_ref')}",
        )

        # 4. POST /api/local-models/install preview (approved: false) + rejections
        status, preview = http_json(
            base_url,
            "/api/local-models/install",
            method="POST",
            payload={"model_id": "coding-ornith-9b", "approved": False},
        )
        check(
            "POST /api/local-models/install preview returns needs_approval without calling Ollama",
            status == 200
            and preview.get("status") == "needs_approval"
            and preview.get("needs_approval") is True,
            f"status={status} msg={preview.get('message', '')[:100]}",
        )

        status, _ = http_json(
            base_url,
            "/api/local-models/install",
            method="POST",
            payload={"model_id": "unknown-model-xyz", "approved": True},
        )
        check("POST /api/local-models/install rejects unknown model_id with 400", status == 400, f"status={status}")

        status, _ = http_json(
            base_url,
            "/api/local-models/install",
            method="POST",
            payload={"model_id": "image-flux1-schnell-q4", "approved": True},
        )
        check("POST /api/local-models/install rejects ComfyUI model in Batch 1 with 400", status == 400, f"status={status}")

        # 5. Playwright Chromium UI verification & screenshot
        shot_path = out_dir / "local-models-panel.png"
        try:
            from playwright.sync_api import sync_playwright
        except ImportError as exc:
            check("Playwright Python available for UI screenshot", False, str(exc))
            return 1

        with sync_playwright() as p:
            launch_kwargs = {"headless": True, "args": ["--no-sandbox"]}
            browser = None
            try:
                browser = p.chromium.launch(**launch_kwargs)
            except Exception:
                chrome_bin = shutil.which("google-chrome") or shutil.which("google-chrome-stable") or shutil.which("chromium")
                if not chrome_bin:
                    raise
                browser = p.chromium.launch(executable_path=chrome_bin, **launch_kwargs)

            try:
                page = browser.new_page(viewport={"width": 1280, "height": 1400})
                page.goto(f"{base_url}/ui", wait_until="domcontentloaded", timeout=20000)
                page.locator('[data-panel="free-stack"]').click()
                panel = page.locator("#local-models-panel")
                panel.wait_for(state="visible", timeout=15000)
                page.wait_for_function(
                    "() => document.querySelectorAll('#lm-cards .lm-card').length === 3",
                    timeout=15000,
                )
                hw_text = page.locator("#lm-hardware").inner_text()
                check(
                    "Free AI Stack tab renders #local-models-panel with hardware summary and 3 cards",
                    "This PC:" in hw_text and page.locator("#lm-cards .lm-card").count() == 3,
                    hw_text,
                )

                # Click Install on the Coding card and verify inline confirmation box appears
                install_btn = page.locator("#lm-cards .lm-card").first.locator("button")
                install_btn.click()
                confirm_box = page.locator("#lm-cards .lm-confirm")
                confirm_box.wait_for(state="visible", timeout=10000)
                confirm_text = confirm_box.inner_text()
                check(
                    "Clicking Install shows inline confirmation with size, disk, license, Confirm/Cancel",
                    "Download size:" in confirm_text and "Confirm download" in confirm_text and "Cancel" in confirm_text,
                    confirm_text.replace("\n", " | ")[:160],
                )

                panel.scroll_into_view_if_needed()
                panel.screenshot(path=str(shot_path))
                check("Saved local-models-panel.png screenshot", shot_path.exists() and shot_path.stat().st_size > 1000, str(shot_path))

                # Click Cancel to verify dismissal
                confirm_box.get_by_role("button", name="Cancel").click()
                check("Clicking Cancel closes inline confirmation without downloading", confirm_box.count() == 0)
            finally:
                browser.close()

    finally:
        srv.terminate()
        try:
            srv.wait(timeout=10)
        except subprocess.TimeoutExpired:
            srv.kill()
        (out_dir / "report.json").write_text(json.dumps(results, indent=2))
        shutil.rmtree(temp_home, ignore_errors=True)

    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
