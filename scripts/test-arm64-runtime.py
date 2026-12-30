#!/usr/bin/env python3
"""Native Linux ARM64 QA harness for bundled OSminiBrowser + VROOOM."""
import http.server
import json
import os
import re
import shutil
import socketserver
import subprocess
import sys
import threading
import time
from pathlib import Path

NORMAL_HTML = r"""<!doctype html>
<html>
<head>
<meta charset="utf-8">
<title>OSminiAI ARM64 Normal Page</title>
<style>
  body { font-family: sans-serif; margin: 0; padding: 32px; background: #0f172a; color: #f8fafc; }
  .card { max-width: 720px; background: #1e293b; border: 2px solid #38bdf8; border-radius: 16px; padding: 28px; }
  h1 { margin: 0 0 12px 0; color: #38bdf8; font-size: 28px; }
  .pill { display: inline-block; background: #0ea5e9; color: #082f49; font-weight: 700; padding: 6px 12px; border-radius: 999px; font-size: 14px; }
  pre { background: #020617; padding: 14px; border-radius: 8px; overflow-wrap: anywhere; font-size: 13px; color: #cbd5e1; }
</style>
</head>
<body>
  <div class="card">
    <span class="pill">LINUX ARM64 BUNDLED BROWSER</span>
    <h1>OSminiAI Normal Page Render</h1>
    <p>Rendered by the bundled Linux ARM64 OSminiBrowser headless shell with no hardware GPU.</p>
    <pre id="ua"></pre>
  </div>
  <script>
    document.getElementById("ua").textContent = "User-Agent: " + navigator.userAgent + "\nViewport: " + window.innerWidth + "x" + window.innerHeight;
  </script>
</body>
</html>
"""

WEBGL_HTML = r"""<!doctype html>
<html>
<head>
<meta charset="utf-8">
<title>OSminiAI ARM64 WebGL Test</title>
<style>
  body { font-family: sans-serif; margin: 0; padding: 24px; background: #0b1020; color: #f8fafc; }
  h1 { margin: 0 0 10px 0; font-size: 22px; color: #a7f3d0; }
  canvas { display: block; border: 2px solid #34d399; border-radius: 8px; background: #000; }
  #info { margin-top: 14px; background: #111827; border: 1px solid #374151; border-radius: 8px; padding: 12px; font-family: monospace; font-size: 14px; white-space: pre-wrap; }
</style>
</head>
<body>
  <h1 id="heading">OSminiAI ARM64 WebGL Verification</h1>
  <canvas id="gl" width="640" height="320"></canvas>
  <div id="info">Initializing WebGL...</div>
  <script>
    const canvas = document.getElementById("gl");
    const gl = canvas.getContext("webgl2") || canvas.getContext("webgl") || canvas.getContext("experimental-webgl");
    const info = document.getElementById("info");
    if (!gl) {
      info.textContent = "WEBGL_ERROR: could not create WebGL context";
      document.title = "WEBGL_FAILED";
    } else {
      const vsSrc = "attribute vec2 p; attribute vec3 c; varying vec3 vc; void main(){ vc=c; gl_Position=vec4(p,0.0,1.0); }";
      const fsSrc = "precision mediump float; varying vec3 vc; void main(){ gl_FragColor=vec4(vc,1.0); }";
      function sh(type, src){ const s=gl.createShader(type); gl.shaderSource(s,src); gl.compileShader(s); return s; }
      const prog = gl.createProgram();
      gl.attachShader(prog, sh(gl.VERTEX_SHADER, vsSrc));
      gl.attachShader(prog, sh(gl.FRAGMENT_SHADER, fsSrc));
      gl.linkProgram(prog);
      gl.useProgram(prog);
      const data = new Float32Array([
         0.0,  0.75, 1.0, 0.25, 0.35,
        -0.75,-0.65, 0.15, 0.85, 0.95,
         0.75,-0.65, 0.95, 0.85, 0.15,
      ]);
      const buf = gl.createBuffer();
      gl.bindBuffer(gl.ARRAY_BUFFER, buf);
      gl.bufferData(gl.ARRAY_BUFFER, data, gl.STATIC_DRAW);
      const pLoc = gl.getAttribLocation(prog, "p");
      const cLoc = gl.getAttribLocation(prog, "c");
      gl.enableVertexAttribArray(pLoc);
      gl.vertexAttribPointer(pLoc, 2, gl.FLOAT, false, 20, 0);
      gl.enableVertexAttribArray(cLoc);
      gl.vertexAttribPointer(cLoc, 3, gl.FLOAT, false, 20, 8);
      gl.viewport(0, 0, canvas.width, canvas.height);
      gl.clearColor(0.08, 0.12, 0.24, 1.0);
      gl.clear(gl.COLOR_BUFFER_BIT);
      gl.drawArrays(gl.TRIANGLES, 0, 3);
      gl.finish();

      const px = new Uint8Array(4);
      gl.readPixels(320, 160, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, px);
      const dbg = gl.getExtension("WEBGL_debug_renderer_info");
      const renderer = gl.getParameter(gl.RENDERER);
      const vendor = gl.getParameter(gl.VENDOR);
      const unmaskedRenderer = dbg ? gl.getParameter(dbg.UNMASKED_RENDERER_WEBGL) : "(no debug ext)";
      const unmaskedVendor = dbg ? gl.getParameter(dbg.UNMASKED_VENDOR_WEBGL) : "(no debug ext)";
      const version = gl.getParameter(gl.VERSION);
      info.textContent = [
        "VERSION: " + version,
        "VENDOR: " + vendor,
        "RENDERER: " + renderer,
        "UNMASKED_VENDOR: " + unmaskedVendor,
        "UNMASKED_RENDERER: " + unmaskedRenderer,
        "CENTER_PIXEL_RGBA: " + Array.from(px).join(","),
      ].join("\n");
      document.title = "WEBGL_OK|" + unmaskedRenderer;
    }
  </script>
</body>
</html>
"""

class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path.startswith("/normal"):
            body = NORMAL_HTML.encode()
        else:
            body = WEBGL_HTML.encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)
    def log_message(self, fmt, *args):
        pass

def run_cmd(cmd, env=None):
    t0 = time.monotonic()
    p = subprocess.run(cmd, capture_output=True, text=True, env=env, timeout=120)
    dt = round(time.monotonic() - t0, 3)
    return p.returncode, p.stdout, p.stderr, dt

def main():
    osminiai_bin = Path(sys.argv[1]).resolve()
    out_dir = Path(sys.argv[2]).resolve()
    home_dir = Path(sys.argv[3]).resolve()
    out_dir.mkdir(parents=True, exist_ok=True)
    home_dir.mkdir(parents=True, exist_ok=True)

    report = {
        "uname_m": os.uname().machine,
        "dri_nodes": sorted(str(p) for p in Path("/dev/dri").glob("renderD*")) if Path("/dev/dri").exists() else [],
        "checks": {},
    }

    # 1. osminiai doctor --json
    default_env = os.environ.copy()
    default_env.pop("OSMINIAI_CPU_RENDERER", None)
    rc, stdout, stderr, dt = run_cmd([str(osminiai_bin), "--home", str(home_dir), "doctor", "--json"], default_env)
    if rc != 0:
        raise SystemExit(f"doctor failed (rc={rc}): {stderr}")
    doctor = json.loads(stdout)
    (out_dir / "doctor.json").write_text(json.dumps(doctor, indent=2) + "\n")
    gfx = doctor["graphics"]
    assert gfx["default_cpu_renderer"] == "auto", gfx
    assert gfx["configured_cpu_renderer"] == "auto", gfx
    assert gfx["arch"] == "aarch64", f"expected aarch64, got {gfx['arch']}"
    assert gfx["bundled_browser"] and gfx["bundled_browser"].endswith("/osminibrowser/headless_shell"), f"unexpected bundled_browser: {gfx['bundled_browser']}"
    vrooom_info = gfx["cpu_renderers"]["vrooom"]
    assert vrooom_info["installed"] is True, f"vrooom not installed: {vrooom_info}"
    assert vrooom_info["usable"] is True, f"vrooom not usable: {vrooom_info}"
    report["checks"]["doctor"] = {
        "pass": True,
        "elapsed_s": dt,
        "bundled_browser": gfx["bundled_browser"],
        "vrooom_usable": vrooom_info["usable"],
        "recommended_cpu_renderer": gfx["recommended_cpu_renderer"],
        "hardware_gpu_detected": gfx["hardware_gpu_detected"],
    }

    # Start local HTTP server
    httpd = socketserver.TCPServer(("127.0.0.1", 0), Handler)
    port = httpd.server_address[1]
    thread = threading.Thread(target=httpd.serve_forever, daemon=True)
    thread.start()

    try:
        # Helper to run screenshot + DOM capture via osminiai adapters run
        def capture(name, path, cpu_renderer, expect_substr):
            shot_vfs = f"{name}.png"
            shot_host = out_dir / f"{name}.png"
            dom_vfs = f"{name}.html"
            cmd_shot = [
                str(osminiai_bin), "--home", str(home_dir),
                "adapters", "run", "headless_browser_screenshot",
                "--url", f"http://127.0.0.1:{port}{path}",
                "--output", shot_vfs,
                "--width", "800", "--height", "520",
                "--wait-ms", "600",
                "--fresh-profile",
            ]
            if cpu_renderer:
                cmd_shot += ["--cpu-renderer", cpu_renderer]
            rc1, out1, err1, dt1 = run_cmd(cmd_shot, default_env)
            if rc1 != 0:
                raise SystemExit(f"{name} screenshot failed (rc={rc1}):\nSTDOUT:{out1}\nSTDERR:{err1}")

            # Locate screenshot inside the session VFS under home_dir and copy to out_dir
            matches = list(home_dir.rglob(shot_vfs))
            if not matches:
                raise SystemExit(f"{name}: screenshot {shot_vfs} not found under {home_dir}")
            shutil.copy2(matches[0], shot_host)
            if not shot_host.is_file() or shot_host.stat().st_size < 1000:
                raise SystemExit(f"{name}: screenshot too small ({shot_host.stat().st_size}B)")

            # Capture DOM to verify rendered text / WebGL renderer string
            cmd_dom = [
                str(osminiai_bin), "--home", str(home_dir),
                "adapters", "run", "headless_browser_dump_dom",
                "--url", f"http://127.0.0.1:{port}{path}",
                "--output", dom_vfs,
                "--wait-ms", "600",
                "--fresh-profile",
            ]
            if cpu_renderer:
                cmd_dom += ["--cpu-renderer", cpu_renderer]
            rc2, out2, err2, dt2 = run_cmd(cmd_dom, default_env)
            if rc2 != 0:
                raise SystemExit(f"{name} dom failed (rc={rc2}):\nSTDOUT:{out2}\nSTDERR:{err2}")

            dom_host = out_dir / f"{name}.html"
            dom_matches = list(home_dir.rglob(dom_vfs))
            if dom_matches:
                dom_text = dom_matches[0].read_text(encoding="utf-8", errors="replace")
            else:
                dom_text = out2
            dom_host.write_text(dom_text, encoding="utf-8")

            info_text = dom_text
            m_info = re.search(r'<div id="info"[^>]*>(.*?)</div>', dom_text, re.S)
            if m_info:
                info_text = m_info.group(1)
            unmasked = ""
            m = re.search(r"UNMASKED_RENDERER:\s*([^<\n]+)", info_text)
            if m:
                unmasked = m.group(1).strip()
            center_px = ""
            m2 = re.search(r"CENTER_PIXEL_RGBA:\s*([^<\n]+)", info_text)
            if m2:
                center_px = m2.group(1).strip()

            if name == "webgl-default":
                assert m_info and "VROOOM" in unmasked, f"unexpected default renderer: {unmasked!r}"
            search_target = info_text if m_info else dom_text
            if expect_substr and expect_substr.lower() not in search_target.lower():
                raise SystemExit(
                    f"{name}: expected {expect_substr!r} in DOM, got unmasked={unmasked!r}\nstderr={err1}\n{err2}"
                )

            report["checks"][name] = {
                "pass": True,
                "cpu_renderer": cpu_renderer or "default",
                "screenshot_bytes": shot_host.stat().st_size,
                "screenshot_elapsed_s": dt1,
                "dom_elapsed_s": dt2,
                "unmasked_renderer": unmasked,
                "center_pixel_rgba": center_px,
                "stderr_note": (err1.strip() + " " + err2.strip()).strip()[:300],
            }
            print(f"[PASS] {name}: shot={shot_host.stat().st_size}B ({dt1}s) renderer={unmasked!r} px={center_px!r}")

        capture("normal-page", "/normal.html", None, "OSminiAI Normal Page Render")
        capture("webgl-default", "/webgl.html", None, "VROOOM")
        capture("webgl-vrooom", "/webgl.html", "vrooom", "VROOOM")
        capture("webgl-auto", "/webgl.html", "auto", "VROOOM")
        capture("webgl-swiftshader", "/webgl.html", "swiftshader", "SwiftShader")
    finally:
        httpd.shutdown()
        httpd.server_close()

    # 2. Verify Linux ARM64 portable tools catalog & Blender refusal on real aarch64
    rc_cat, cat_out, cat_err, dt_cat = run_cmd([str(osminiai_bin), "--home", str(home_dir), "tools", "catalog"])
    if rc_cat != 0:
        raise SystemExit(f"tools catalog failed (rc={rc_cat}): {cat_err}")
    catalog = json.loads(cat_out)
    by_name = {item["name"]: item for item in catalog}
    expected_arm_tools = ["ffmpeg", "uv", "node", "jq", "ripgrep", "yt-dlp", "imagemagick"]
    for tname in expected_arm_tools:
        item = by_name.get(tname)
        assert item is not None, f"missing tool {tname} in catalog"
        assert item["os"] == "linux-arm64", f"{tname}: expected linux-arm64, got {item['os']}"
        asset = item.get("asset") or ""
        assert ("arm64" in asset.lower() or "aarch64" in asset.lower()), f"{tname}: expected arm64/aarch64 asset, got {asset!r}"
    blender_item = by_name["blender"]
    assert blender_item["os"] == "linux-arm64"
    assert blender_item.get("asset") is None, f"blender should have no linux-arm64 asset, got {blender_item.get('asset')!r}"

    rc_bl, bl_out, bl_err, dt_bl = run_cmd([
        str(osminiai_bin), "--home", str(home_dir), "tools", "install", "blender", "--dry-run"
    ])
    if rc_bl == 0:
        raise SystemExit(f"blender --dry-run unexpectedly succeeded on linux-arm64: {bl_out}")
    bl_msg = (bl_out + " " + bl_err).strip()
    assert "Linux ARM64" in bl_msg, f"blender refusal missing plain Linux ARM64 message: {bl_msg!r}"
    report["checks"]["tools_catalog_arm64"] = {
        "pass": True,
        "elapsed_s": dt_cat,
        "arm64_tools": {t: by_name[t]["asset"] for t in expected_arm_tools},
        "blender_asset": blender_item.get("asset"),
        "blender_refusal_elapsed_s": dt_bl,
        "blender_refusal_message": bl_msg[:240],
    }
    print(f"[PASS] tools_catalog_arm64: 7 ARM64 tools verified, blender refused cleanly")

    (out_dir / "test-report.json").write_text(json.dumps(report, indent=2) + "\n")
    print("=== ALL ARM64 RUNTIME QA CHECKS PASSED ===")

if __name__ == "__main__":
    main()
