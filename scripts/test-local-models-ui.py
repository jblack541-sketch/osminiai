#!/usr/bin/env python3
"""End-to-end API + dashboard UI verification for Batch 2 Local Models.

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
import urllib.parse
import urllib.request
from pathlib import Path


def pick_free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def http_json(base_url: str, path: str, method: str = "GET", payload=None, extra_headers=None):
    data = None
    headers = {}
    if payload is not None:
        data = json.dumps(payload).encode("utf-8")
        headers["Content-Type"] = "application/json"
    if extra_headers:
        headers.update(extra_headers)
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

        # 1. GET /api/local-models/recommendations (actual host hardware)
        status, recs = http_json(base_url, "/api/local-models/recommendations")
        check(
            "GET /api/local-models/recommendations returns hardware, 3 categories, and kv_cache_note",
            status == 200
            and "hardware" in recs
            and "coding" in recs
            and "image" in recs
            and "video" in recs
            and recs.get("override_mode") == "auto"
            and "OLLAMA_KV_CACHE_TYPE=q8_0" in str(recs.get("kv_cache_note", "")),
            f"status={status} tier={recs.get('hardware', {}).get('tier')}",
        )
        coding_model = (recs.get("coding") or {}).get("recommended") or {}
        check(
            "recommended coding model has permissive commercial license and >= 16K context",
            coding_model.get("commercial_ok") is True
            and coding_model.get("license") in ("Apache-2.0", "MIT")
            and str(coding_model.get("license_url", "")).startswith("https://")
            and int(coding_model.get("recommended_ctx") or 0) >= 16384,
            f"model={coding_model.get('id')} ctx={coding_model.get('recommended_ctx')} license={coding_model.get('license')}",
        )

        # 1b. Simulated 8 GB RTX 3050 + 16 GB RAM recommendations
        sim_query = urllib.parse.urlencode(
            {
                "sim_vram_mb": "8192",
                "sim_ram_mb": "16384",
                "sim_gpu": "NVIDIA GeForce RTX 3050",
                "sim_disk_mb": "51200",
            }
        )
        status, recs_8gb = http_json(base_url, f"/api/local-models/recommendations?{sim_query}")
        sim_image_cat = recs_8gb.get("image") or {}
        sim_image = sim_image_cat.get("recommended") or {}
        sim_image_files = sim_image.get("files") or []
        sim_video = (recs_8gb.get("video") or {}).get("recommended") or {}
        sim_video_files = sim_video.get("files") or []
        check(
            "simulated 8 GB RTX 3050 + 16 GB RAM picks Ornith 9B, Z-Image-Turbo INT8 (12.2 GB, Apache-2.0, 3 verified files), and Wan2.1 1.3B (3 verified files)",
            status == 200
            and (recs_8gb.get("hardware") or {}).get("tier") == "mainstream8_gb"
            and ((recs_8gb.get("coding") or {}).get("recommended") or {}).get("id") == "coding-ornith-9b"
            and sim_image_cat.get("supported_locally") is True
            and sim_image_cat.get("can_one_click_install") is True
            and sim_image.get("id") == "image-z-image-turbo-int8"
            and sim_image.get("name") == "Z-Image-Turbo INT8 (6-8 GB)"
            and abs(float(sim_image.get("download_gb") or 0) - 12.2) < 0.05
            and sim_image.get("license") == "Apache-2.0"
            and len(sim_image_files) == 3
            and all(len(str(f.get("sha256", ""))) == 64 and int(f.get("size_bytes") or 0) > 0 for f in sim_image_files)
            and sim_video.get("id") == "video-wan21-1.3b-fp16"
            and len(sim_video_files) == 3
            and all(len(str(f.get("sha256", ""))) == 64 and int(f.get("size_bytes") or 0) > 0 for f in sim_video_files),
            f"coding={((recs_8gb.get('coding') or {}).get('recommended') or {}).get('id')} image={sim_image.get('id')} ({len(sim_image_files)} files) video={sim_video.get('id')} ({len(sim_video_files)} files)",
        )

        # 2. POST /api/local-models/prefs roundtrip + security origin/agent checks
        local_origin = {"Origin": base_url}
        status, pref_res = http_json(
            base_url,
            "/api/local-models/prefs",
            method="POST",
            payload={"override_mode": "force_local"},
            extra_headers=local_origin,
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
            extra_headers=local_origin,
        )

        bad_origin_status, _ = http_json(
            base_url,
            "/api/local-models/prefs",
            method="POST",
            payload={"override_mode": "force_cloud"},
            extra_headers={"Origin": "http://evil.example"},
        )
        agent_hdr_status, _ = http_json(
            base_url,
            "/api/local-models/install",
            method="POST",
            payload={"model_id": "coding-ornith-9b", "approved": False},
            extra_headers={"Origin": base_url, "X-OSminiAI-Agent": "1"},
        )
        check(
            "mutating local-models POST routes reject bad Origin and agent header with 403",
            bad_origin_status == 403 and agent_hdr_status == 403,
            f"bad_origin={bad_origin_status} agent_hdr={agent_hdr_status}",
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
                "installed_ollama": ["local-coder:9b"],
            },
        )
        check(
            "POST /api/local-models/route selects ornith-1.5:9b locally on 8 GB GPU and recognizes local-coder:9b equivalent",
            status == 200
            and gpu8_coding.get("target") == "local"
            and (gpu8_coding.get("model") or {}).get("install_ref") == "ornith-1.5:9b"
            and gpu8_coding.get("installed_match") == "local-coder:9b"
            and gpu8_coding.get("needs_install") is False,
            f"target={gpu8_coding.get('target')} match={gpu8_coding.get('installed_match')}",
        )

        # 4. POST /api/local-models/install preview + status/cancel endpoints + rejections
        status, preview = http_json(
            base_url,
            "/api/local-models/install",
            method="POST",
            payload={"model_id": "coding-ornith-9b", "approved": False},
            extra_headers=local_origin,
        )
        check(
            "POST /api/local-models/install preview returns needs_approval without calling Ollama",
            status == 200
            and preview.get("status") == "needs_approval"
            and preview.get("needs_approval") is True,
            f"status={status} msg={preview.get('message', '')[:100]}",
        )

        status, install_status = http_json(base_url, "/api/local-models/install/status")
        check(
            "GET /api/local-models/install/status returns idle when no download is active",
            status == 200 and install_status.get("status") == "idle",
            f"status={status} job_status={install_status.get('status')}",
        )

        status, cancel_res = http_json(
            base_url,
            "/api/local-models/install/cancel",
            method="POST",
            payload={},
            extra_headers=local_origin,
        )
        check(
            "POST /api/local-models/install/cancel answers cleanly",
            status == 200 and cancel_res.get("ok") is True,
            f"status={status}",
        )

        status, _ = http_json(
            base_url,
            "/api/local-models/install",
            method="POST",
            payload={"model_id": "unknown-model-xyz", "approved": True},
            extra_headers=local_origin,
        )
        check("POST /api/local-models/install rejects unknown model_id with 400", status == 400, f"status={status}")

        status, comfy_preview = http_json(
            base_url,
            "/api/local-models/install",
            method="POST",
            payload={"model_id": "image-z-image-turbo-int8", "approved": False},
            extra_headers=local_origin,
        )
        comfy_preview_files = (comfy_preview.get("model") or {}).get("files") or []
        check(
            "POST /api/local-models/install preview for ComfyUI image-z-image-turbo-int8 returns 200 with needs_approval and 3 component files",
            status == 200
            and comfy_preview.get("status") == "needs_approval"
            and comfy_preview.get("needs_approval") is True
            and (comfy_preview.get("model") or {}).get("id") == "image-z-image-turbo-int8"
            and len(comfy_preview_files) == 3
            and all(
                f.get("name")
                and int(f.get("size_bytes") or 0) > 0
                and len(str(f.get("sha256", ""))) == 64
                and f.get("license") == "Apache-2.0"
                for f in comfy_preview_files
            ),
            f"status={status} files={len(comfy_preview_files)} msg={comfy_preview.get('message', '')[:100]}",
        )

        # 5. Playwright Chromium UI verification & TWO screenshots (CPU + simulated 8 GB GPU)
        cpu_shot_path = out_dir / "local-models-panel-cpu.png"
        gpu_shot_path = out_dir / "local-models-panel-8gb.png"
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

                # 5a. Actual host (CPU-only CI VM) layout -> local-models-panel-cpu.png
                page.goto(f"{base_url}/ui", wait_until="domcontentloaded", timeout=20000)
                fs_nav = page.locator('[data-panel="free-stack"]')
                if fs_nav.count() > 0 and fs_nav.first.is_visible():
                    fs_nav.first.click()
                elif page.locator('[data-shell-nav="ai-setup"]').count() > 0 and page.locator('[data-shell-nav="ai-setup"]').first.is_visible():
                    page.locator('[data-shell-nav="ai-setup"]').first.click()
                else:
                    page.evaluate("() => { const b = document.querySelector('[data-panel=\"free-stack\"]'); if (b) b.click(); }")
                open_pc = page.locator("#shell-open-pc")
                if open_pc.count() > 0 and open_pc.first.is_visible():
                    open_pc.first.click()
                panel = page.locator("#local-models-panel")
                panel.wait_for(state="visible", timeout=15000)
                page.wait_for_function(
                    "() => document.querySelectorAll('#lm-cards .lm-card').length === 3",
                    timeout=15000,
                )
                hw_text = page.locator("#lm-hardware").inner_text()
                is_cpu_tier = (recs.get("hardware") or {}).get("tier") == "cpu_only"
                check(
                    "Free AI Stack tab renders #local-models-panel with clean hardware summary and 3 cards",
                    "This PC:" in hw_text
                    and page.locator("#lm-cards .lm-card").count() == 3
                    and "Graphics Adapter" not in hw_text
                    and (not is_cpu_tier or "No graphics card found" in hw_text),
                    hw_text,
                )

                # Each card must have at most 1 warning line
                max_warns = page.evaluate(
                    "() => Math.max(...Array.from(document.querySelectorAll('#lm-cards .lm-card')).map(c => c.querySelectorAll('.lm-warn').length))"
                )
                check("Each card has at most one warning line (no stacked warnings)", max_warns <= 1, f"max_warns={max_warns}")

                # Click Install on the Coding card and verify non-duplicated inline confirmation box
                install_btn = page.locator("#lm-cards .lm-card").first.locator("button")
                install_btn.click()
                confirm_box = page.locator("#lm-cards .lm-confirm")
                confirm_box.wait_for(state="visible", timeout=10000)
                confirm_text = confirm_box.inner_text()
                check(
                    "Inline confirmation shows non-duplicated size, disk, license, Confirm/Cancel",
                    confirm_text.count("Download size:") == 1
                    and confirm_text.count("License:") == 1
                    and "Confirm download" in confirm_text
                    and "Cancel" in confirm_text,
                    confirm_text.replace("\n", " | ")[:180],
                )

                panel.scroll_into_view_if_needed()
                panel.screenshot(path=str(cpu_shot_path))
                check(
                    "Saved local-models-panel-cpu.png screenshot",
                    cpu_shot_path.exists() and cpu_shot_path.stat().st_size > 1000,
                    str(cpu_shot_path),
                )

                # Click Cancel to verify dismissal
                confirm_box.get_by_role("button", name="Cancel").click()
                check("Clicking Cancel closes inline confirmation without downloading", confirm_box.count() == 0)

                # 5b. Simulated 8 GB RTX 3050 GPU layout -> local-models-panel-8gb.png
                page.goto(f"{base_url}/ui?{sim_query}", wait_until="domcontentloaded", timeout=20000)
                fs_nav = page.locator('[data-panel="free-stack"]')
                if fs_nav.count() > 0 and fs_nav.first.is_visible():
                    fs_nav.first.click()
                elif page.locator('[data-shell-nav="ai-setup"]').count() > 0 and page.locator('[data-shell-nav="ai-setup"]').first.is_visible():
                    page.locator('[data-shell-nav="ai-setup"]').first.click()
                else:
                    page.evaluate("() => { const b = document.querySelector('[data-panel=\"free-stack\"]'); if (b) b.click(); }")
                open_pc = page.locator("#shell-open-pc")
                if open_pc.count() > 0 and open_pc.first.is_visible():
                    open_pc.first.click()
                panel = page.locator("#local-models-panel")
                panel.wait_for(state="visible", timeout=15000)
                page.wait_for_function(
                    "() => document.querySelectorAll('#lm-cards .lm-card').length === 3 && document.getElementById('lm-hardware').textContent.includes('RTX 3050')",
                    timeout=15000,
                )
                hw_8gb_text = page.locator("#lm-hardware").inner_text()
                cards_8gb_text = page.locator("#lm-cards").inner_text()
                max_warns_8gb = page.evaluate(
                    "() => Math.max(...Array.from(document.querySelectorAll('#lm-cards .lm-card')).map(c => c.querySelectorAll('.lm-warn').length))"
                )
                image_card_8gb = page.locator("#lm-cards .lm-card").nth(1)
                image_card_text = image_card_8gb.inner_text()
                image_install_btn = image_card_8gb.get_by_role("button", name="Install")
                has_image_install_btn = image_install_btn.count() == 1 and image_install_btn.is_visible()
                check(
                    "Simulated 8 GB RTX 3050 panel renders Ornith 1.5 9B, Z-Image-Turbo INT8 (12.2 GB, Apache-2.0) with Install button, and Wan2.1 1.3B",
                    "NVIDIA GeForce RTX 3050" in hw_8gb_text
                    and "8.0 GB graphics memory" in hw_8gb_text
                    and "Ornith 1.5 9B" in cards_8gb_text
                    and "Z-Image-Turbo INT8 (6-8 GB)" in image_card_text
                    and "12.2 GB" in image_card_text
                    and "Apache-2.0" in image_card_text
                    and has_image_install_btn
                    and "Wan2.1 1.3B" in cards_8gb_text
                    and max_warns_8gb <= 1,
                    f"{hw_8gb_text} | image_install_btn={has_image_install_btn}",
                )

                panel.scroll_into_view_if_needed()
                panel.screenshot(path=str(gpu_shot_path))
                check(
                    "Saved local-models-panel-8gb.png screenshot",
                    gpu_shot_path.exists() and gpu_shot_path.stat().st_size > 1000,
                    str(gpu_shot_path),
                )

                # 5c. Agents editor exposes Private and Auto (Local Models router) checkboxes
                bot_nav = page.locator('[data-panel="bot-chat"]')
                if bot_nav.count() > 0 and bot_nav.first.is_visible():
                    bot_nav.first.click()
                else:
                    page.evaluate("() => { const b = document.querySelector('[data-panel=\"bot-chat\"]'); if (b) b.click(); }")
                bot_add = page.locator("#bot-add")
                if bot_add.count() > 0 and bot_add.first.is_visible():
                    bot_add.first.click()
                else:
                    page.evaluate("() => { const b = document.getElementById('bot-add'); if (b) b.click(); }")
                page.locator("#bot-form").wait_for(state="visible", timeout=10000)
                has_priv = page.locator("#bot-private").is_visible()
                has_router = page.locator("#bot-local-router").is_visible()
                check(
                    "Agents editor shows Private and Auto local-models router checkboxes",
                    has_priv and has_router,
                    f"private={has_priv} local_router={has_router}",
                )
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
