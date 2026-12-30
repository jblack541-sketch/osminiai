#!/usr/bin/env python3
"""Windows GPU-less WebGL verification harness for bundled OSminiBrowser.

Usage:
  python scripts/test-windows-webgl.py <path-to-osminiai.exe> <out-dir>
"""
import html
import http.server
import json
import os
import re
import shutil
import struct
import subprocess
import sys
import threading
import time
import zlib
from pathlib import Path

WEBGL_HTML = r"""<!doctype html>
<html>
<head>
<meta charset="utf-8">
<title>OSminiAI Windows WebGL Test</title>
<style>
  body { font-family: sans-serif; margin: 0; padding: 24px; background: #0b1020; color: #f8fafc; }
  h1 { margin: 0 0 10px 0; font-size: 22px; color: #a7f3d0; }
  canvas { display: block; border: 2px solid #34d399; border-radius: 8px; background: #000; }
  #info { margin-top: 14px; background: #111827; border: 1px solid #374151; border-radius: 8px; padding: 12px; font-family: monospace; font-size: 14px; white-space: pre-wrap; }
</style>
</head>
<body>
  <h1 id="heading">OSminiAI Windows WebGL Verification</h1>
  <canvas id="gl" width="640" height="320"></canvas>
  <div id="info">Initializing WebGL...</div>
  <script>
    const canvas = document.getElementById("gl");
    const info = document.getElementById("info");
    try {
      let contextKind = "webgl2";
      let gl = canvas.getContext("webgl2");
      if (!gl) {
        contextKind = "webgl";
        gl = canvas.getContext("webgl") || canvas.getContext("experimental-webgl");
      }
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
        const renderer = gl.getParameter(gl.RENDERER) || "";
        const vendor = gl.getParameter(gl.VENDOR) || "";
        const unmaskedRenderer = dbg ? (gl.getParameter(dbg.UNMASKED_RENDERER_WEBGL) || "") : "(no debug ext)";
        const unmaskedVendor = dbg ? (gl.getParameter(dbg.UNMASKED_VENDOR_WEBGL) || "") : "(no debug ext)";
        const version = gl.getParameter(gl.VERSION) || "";
        info.textContent = [
          "CONTEXT: " + contextKind,
          "VERSION: " + version,
          "VENDOR: " + vendor,
          "RENDERER: " + renderer,
          "UNMASKED_VENDOR: " + unmaskedVendor,
          "UNMASKED_RENDERER: " + unmaskedRenderer,
          "CENTER_PIXEL_RGBA: " + Array.from(px).join(","),
        ].join("\n");
        document.title = "WEBGL_OK|" + (unmaskedRenderer && unmaskedRenderer !== "(no debug ext)" ? unmaskedRenderer : renderer);
      }
    } catch (err) {
      info.textContent = "WEBGL_ERROR: " + (err && err.message ? err.message : String(err));
      document.title = "WEBGL_FAILED";
    }
  </script>
</body>
</html>
"""


class WebGLHandler(http.server.BaseHTTPRequestHandler):
    def do_GET(self) -> None:
        body = WEBGL_HTML.encode("utf-8")
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, fmt: str, *args: object) -> None:
        pass


def run_cmd(cmd: list[str], env: dict[str, str] | None = None) -> tuple[int, str, str, float]:
    t0 = time.monotonic()
    proc = subprocess.run(
        cmd,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        env=env,
        timeout=180,
    )
    dt = round(time.monotonic() - t0, 3)
    return proc.returncode, proc.stdout, proc.stderr, dt


def count_png_distinct_rgb(png_path: Path, sample_limit: int = 256) -> tuple[int, int, int]:
    """Decode an 8-bit RGB/RGBA PNG using only stdlib and count distinct RGB colors."""
    raw = png_path.read_bytes()
    if raw[:8] != b"\x89PNG\r\n\x1a\n":
        raise ValueError(f"{png_path} does not have a valid PNG signature")

    width = height = bit_depth = color_type = 0
    idat = bytearray()
    pos = 8
    while pos + 8 <= len(raw):
        length, ctype = struct.unpack(">I4s", raw[pos:pos + 8])
        pos += 8
        data = raw[pos:pos + length]
        pos += length + 4  # skip CRC
        if ctype == b"IHDR":
            width, height, bit_depth, color_type, comp, flt, interlace = struct.unpack(">IIBBBBB", data)
            if comp != 0 or flt != 0 or interlace != 0:
                return width, height, -1
        elif ctype == b"IDAT":
            idat.extend(data)
        elif ctype == b"IEND":
            break

    if bit_depth != 8 or color_type not in (2, 6) or width == 0 or height == 0:
        return width, height, -1

    bpp = 3 if color_type == 2 else 4
    stride = width * bpp
    decompressed = zlib.decompress(bytes(idat))
    if len(decompressed) < height * (stride + 1):
        raise ValueError("Truncated PNG image data")

    prev = bytearray(stride)
    colors: set[tuple[int, int, int]] = set()
    offset = 0
    for _ in range(height):
        ftype = decompressed[offset]
        offset += 1
        row = bytearray(decompressed[offset:offset + stride])
        offset += stride

        if ftype == 1:  # Sub
            for i in range(bpp, stride):
                row[i] = (row[i] + row[i - bpp]) & 0xFF
        elif ftype == 2:  # Up
            for i in range(stride):
                row[i] = (row[i] + prev[i]) & 0xFF
        elif ftype == 3:  # Average
            for i in range(stride):
                left = row[i - bpp] if i >= bpp else 0
                row[i] = (row[i] + ((left + prev[i]) >> 1)) & 0xFF
        elif ftype == 4:  # Paeth
            for i in range(stride):
                a = row[i - bpp] if i >= bpp else 0
                b = prev[i]
                c = prev[i - bpp] if i >= bpp else 0
                p = a + b - c
                pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
                pr = a if (pa <= pb and pa <= pc) else (b if pb <= pc else c)
                row[i] = (row[i] + pr) & 0xFF
        elif ftype != 0:
            return width, height, -1

        for i in range(0, stride, bpp):
            colors.add((row[i], row[i + 1], row[i + 2]))
            if len(colors) >= sample_limit:
                return width, height, len(colors)
        prev = row

    return width, height, len(colors)


def extract_field(text: str, label: str) -> str:
    match = re.search(rf"^{re.escape(label)}:\s*(.*)$", text, re.MULTILINE)
    return match.group(1).strip() if match else ""


def main() -> int:
    if len(sys.argv) != 3:
        print(f"Usage: {sys.argv[0]} <path-to-osminiai.exe> <out-dir>", file=sys.stderr)
        return 2

    osminiai_exe = Path(sys.argv[1]).resolve()
    out_dir = Path(sys.argv[2]).resolve()
    home_dir = out_dir / "home"
    if not osminiai_exe.is_file():
        print(f"FAIL: binary not found: {osminiai_exe}", file=sys.stderr)
        return 2

    out_dir.mkdir(parents=True, exist_ok=True)
    home_dir.mkdir(parents=True, exist_ok=True)

    total_start = time.monotonic()
    report: dict = {
        "pass": False,
        "osminiai_exe": str(osminiai_exe),
        "out_dir": str(out_dir),
        "screenshot_path": str(out_dir / "webgl.png"),
        "dom_path": str(out_dir / "webgl.html"),
        "timings_s": {},
        "webgl": {},
        "visual_check": {},
        "observe": {},
    }

    env = os.environ.copy()
    env.pop("OSMINIAI_NO_UPDATE", None)

    httpd = http.server.ThreadingHTTPServer(("127.0.0.1", 0), WebGLHandler)
    port = httpd.server_address[1]
    thread = threading.Thread(target=httpd.serve_forever, daemon=True)
    thread.start()

    try:
        # 1. Capture doctor graphics summary for context (bundled browser, GPU detection).
        rc_doc, out_doc, err_doc, dt_doc = run_cmd(
            [str(osminiai_exe), "--home", str(home_dir), "doctor", "--json"],
            env=env,
        )
        report["timings_s"]["doctor"] = dt_doc
        if rc_doc == 0 and out_doc.strip():
            try:
                doctor = json.loads(out_doc)
                report["doctor_graphics"] = doctor.get("graphics")
            except json.JSONDecodeError:
                report["doctor_error"] = out_doc[:300]
        else:
            report["doctor_error"] = (err_doc or out_doc).strip()[:300]

        url = f"http://127.0.0.1:{port}/webgl.html"

        # 2. Capture WebGL screenshot via bundled osminibrowser.
        shot_vfs = "webgl.png"
        shot_host = out_dir / "webgl.png"
        rc_shot, out_shot, err_shot, dt_shot = run_cmd(
            [
                str(osminiai_exe), "--home", str(home_dir),
                "adapters", "run", "headless_browser_screenshot",
                "--url", url,
                "--output", shot_vfs,
                "--width", "800", "--height", "520",
                "--wait-ms", "800",
                "--fresh-profile",
            ],
            env=env,
        )
        report["timings_s"]["screenshot"] = dt_shot
        if rc_shot != 0:
            raise RuntimeError(
                f"headless_browser_screenshot failed (rc={rc_shot}):\nSTDOUT: {out_shot}\nSTDERR: {err_shot}"
            )

        matches = list(home_dir.rglob(shot_vfs))
        if not matches:
            raise RuntimeError(f"screenshot {shot_vfs} not found under {home_dir}")
        shutil.copy2(matches[0], shot_host)
        shot_size = shot_host.stat().st_size
        report["screenshot_bytes"] = shot_size
        if shot_size < 1000:
            raise RuntimeError(f"screenshot {shot_host} is unexpectedly small ({shot_size} bytes)")

        # 3. Verify screenshot is not blank via `osminiai visual check` and distinct PNG RGB colors.
        rc_vis, out_vis, err_vis, dt_vis = run_cmd(
            [str(osminiai_exe), "--home", str(home_dir), "visual", "check", str(shot_host)],
            env=env,
        )
        report["timings_s"]["visual_check"] = dt_vis
        if rc_vis != 0:
            raise RuntimeError(f"visual check failed (rc={rc_vis}):\nSTDOUT: {out_vis}\nSTDERR: {err_vis}")
        visual_report = json.loads(out_vis)
        png_w, png_h, distinct_rgb = count_png_distinct_rgb(shot_host)
        visual_report["png_width"] = png_w
        visual_report["png_height"] = png_h
        visual_report["distinct_rgb_colors"] = distinct_rgb
        report["visual_check"] = visual_report
        if visual_report.get("is_blank") is not False:
            raise RuntimeError(f"screenshot looks blank according to visual check: {visual_report}")
        if distinct_rgb >= 0 and distinct_rgb <= 10:
            raise RuntimeError(f"screenshot has too few distinct RGB colors ({distinct_rgb})")

        # 4. Capture DOM to inspect WebGL context info, renderer, vendor, version, and title.
        dom_vfs = "webgl.html"
        dom_host = out_dir / "webgl.html"
        rc_dom, out_dom, err_dom, dt_dom = run_cmd(
            [
                str(osminiai_exe), "--home", str(home_dir),
                "adapters", "run", "headless_browser_dump_dom",
                "--url", url,
                "--output", dom_vfs,
                "--wait-ms", "800",
                "--fresh-profile",
            ],
            env=env,
        )
        report["timings_s"]["dump_dom"] = dt_dom
        if rc_dom != 0:
            raise RuntimeError(
                f"headless_browser_dump_dom failed (rc={rc_dom}):\nSTDOUT: {out_dom}\nSTDERR: {err_dom}"
            )

        dom_matches = list(home_dir.rglob(dom_vfs))
        if dom_matches:
            dom_text = dom_matches[0].read_text(encoding="utf-8", errors="replace")
        else:
            # Adapter CLI prints JSON with stdout containing the DOM if not written to VFS.
            try:
                dom_text = json.loads(out_dom).get("stdout", out_dom)
            except json.JSONDecodeError:
                dom_text = out_dom
        dom_host.write_text(dom_text, encoding="utf-8")

        m_title = re.search(r"<title[^>]*>(.*?)</title>", dom_text, re.S | re.I)
        title = html.unescape(m_title.group(1)).strip() if m_title else ""
        m_info = re.search(r'<div id="info"[^>]*>(.*?)</div>', dom_text, re.S | re.I)
        info_text = html.unescape(m_info.group(1)).strip() if m_info else ""

        webgl_info = {
            "title": title,
            "context": extract_field(info_text, "CONTEXT"),
            "version": extract_field(info_text, "VERSION"),
            "vendor": extract_field(info_text, "VENDOR"),
            "renderer": extract_field(info_text, "RENDERER"),
            "unmasked_vendor": extract_field(info_text, "UNMASKED_VENDOR"),
            "unmasked_renderer": extract_field(info_text, "UNMASKED_RENDERER"),
            "center_pixel_rgba": extract_field(info_text, "CENTER_PIXEL_RGBA"),
        }
        report["webgl"] = webgl_info

        if "WEBGL_FAILED" in title or "WEBGL_FAILED" in dom_text:
            raise RuntimeError(f"WebGL context creation failed: title={title!r} info={info_text!r}")
        if "WEBGL_ERROR" in info_text or "WEBGL_ERROR" in dom_text:
            raise RuntimeError(f"WebGL reported an error: info={info_text!r}")
        if not title.startswith("WEBGL_OK|"):
            raise RuntimeError(f"Unexpected page title (expected WEBGL_OK|...): {title!r} info={info_text!r}")
        if not webgl_info["renderer"] or not webgl_info["vendor"] or not webgl_info["version"]:
            raise RuntimeError(f"Missing WebGL metadata in #info: {webgl_info}")
        if not webgl_info["center_pixel_rgba"] or webgl_info["center_pixel_rgba"] == "0,0,0,0":
            raise RuntimeError(f"WebGL canvas center pixel was empty: {webgl_info}")

        # 5. Also verify headless_browser_observe succeeds and reports a non-blank page.
        rc_obs, out_obs, err_obs, dt_obs = run_cmd(
            [
                str(osminiai_exe), "--home", str(home_dir),
                "adapters", "run", "headless_browser_observe",
                "--url", url,
                "--wait-ms", "800",
                "--fresh-profile",
            ],
            env=env,
        )
        report["timings_s"]["observe"] = dt_obs
        if rc_obs != 0:
            raise RuntimeError(
                f"headless_browser_observe failed (rc={rc_obs}):\nSTDOUT: {out_obs}\nSTDERR: {err_obs}"
            )
        obs_outer = json.loads(out_obs)
        obs_payload = json.loads(obs_outer["stdout"]) if isinstance(obs_outer.get("stdout"), str) else obs_outer
        obs_blank = obs_payload.get("blank", {})
        report["observe"] = {
            "pass": obs_blank.get("is_blank") is False,
            "elapsed_s": dt_obs,
            "blank": obs_blank,
        }
        if obs_blank.get("is_blank") is not False:
            raise RuntimeError(f"headless_browser_observe reported blank frame: {obs_blank}")

        report["pass"] = True
    except Exception as exc:
        report["error"] = repr(exc)
        print(f"[FAIL] Windows WebGL check failed: {exc}", file=sys.stderr)
    finally:
        httpd.shutdown()
        httpd.server_close()
        report["timings_s"]["total"] = round(time.monotonic() - total_start, 3)
        report_path = out_dir / "windows-webgl-report.json"
        report_path.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")

    if report["pass"]:
        w = report["webgl"]
        v = report["visual_check"]
        t = report["timings_s"]
        print("[PASS] Windows GPU-less WebGL verification succeeded")
        print(f"  Context:           {w['context']}")
        print(f"  Version:           {w['version']}")
        print(f"  Vendor:            {w['vendor']}")
        print(f"  Renderer:          {w['renderer']}")
        print(f"  Unmasked Vendor:   {w['unmasked_vendor']}")
        print(f"  Unmasked Renderer: {w['unmasked_renderer']}")
        print(f"  Center Pixel RGBA: {w['center_pixel_rgba']}")
        print(f"  Screenshot:        {report['screenshot_path']} ({report['screenshot_bytes']} bytes, {v.get('width')}x{v.get('height')}, distinct_rgb>={v.get('distinct_rgb_colors')})")
        print(f"  Visual Check:      is_blank={v.get('is_blank')} ({v.get('reason')})")
        print(f"  Timings (s):       screenshot={t.get('screenshot')} dump_dom={t.get('dump_dom')} observe={t.get('observe')} total={t.get('total')}")
        print(f"  Report:            {out_dir / 'windows-webgl-report.json'}")
        return 0

    print(f"Report written to {out_dir / 'windows-webgl-report.json'}", file=sys.stderr)
    return 1


if __name__ == "__main__":
    sys.exit(main())
