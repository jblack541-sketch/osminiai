#!/usr/bin/env python3
"""End-to-end verification of ComfyUI through OSminiAI on Linux CPU.

Usage:
  python3 scripts/test-linux-comfyui.py <osminiai_bin> <comfyui_dir> <comfy_python> <out_dir>

Verifies:
  1. Real OSminiAI server boots and reports /api/free-stack/status comfyui=false
     before ComfyUI is started.
  2. Real ComfyUI starts on CPU (--cpu) on 127.0.0.1:8188 and OSminiAI's
     /api/free-stack/status flips to comfyui=true.
  3. OSminiAI's built-in skills/free-stack.json skill imports and runs against
     the live ComfyUI server (saving free-stack-status.json with status 200).
  4. OSminiAI's skill engine (/v1/skills + /v1/skills/<name>/run using http_fetch)
     inspects ComfyUI /object_info, submits a real ComfyUI CPU workflow (using
     an available diffusion checkpoint, otherwise the MIT-licensed
     madebyollin/taesd neural VAE encode->decode model, or ComfyUI's built-in
     EmptyImage/ImageBlend CPU graph as fallback),
     polls /history/<prompt_id>, and saves the generated PNG directly into the
     OSminiAI session workspace via http_fetch save_to.
  5. Generated PNG is verified via OSminiAI's /v1/vfs/file API and raw bytes:
     PNG magic bytes, valid IHDR/IDAT/IEND chunks, non-empty dimensions, and
     non-blank pixel content.
"""

import http.server
import json
import os
import platform
import shutil
import socket
import struct
import subprocess
import sys
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
import zlib
from pathlib import Path

COMFY_PORT = 8188
COMFY_BASE = f"http://127.0.0.1:{COMFY_PORT}"


def pick_free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return int(s.getsockname()[1])


def http_json(
    url: str,
    body: dict | None = None,
    method: str | None = None,
    timeout: float = 30.0,
) -> tuple[int, dict]:
    data = json.dumps(body).encode("utf-8") if body is not None else None
    headers = {"Content-Type": "application/json"} if data is not None else {}
    req_method = method or ("POST" if data is not None else "GET")
    req = urllib.request.Request(url, data=data, headers=headers, method=req_method)
    try:
        with urllib.request.urlopen(req, timeout=timeout) as resp:
            raw = resp.read().decode("utf-8", errors="replace")
            return resp.status, json.loads(raw) if raw.strip() else {}
    except urllib.error.HTTPError as err:
        raw = err.read().decode("utf-8", errors="replace")
        try:
            parsed = json.loads(raw)
        except Exception:
            parsed = {"raw": raw}
        return err.code, parsed


def wait_http_200(url: str, timeout: float = 60.0, proc: subprocess.Popen | None = None) -> dict:
    deadline = time.time() + timeout
    last_err = ""
    while time.time() < deadline:
        if proc is not None and proc.poll() is not None:
            raise RuntimeError(f"process exited early with code {proc.returncode} while waiting for {url}")
        try:
            with urllib.request.urlopen(url, timeout=3.0) as resp:
                if resp.status == 200:
                    raw = resp.read().decode("utf-8", errors="replace")
                    try:
                        return json.loads(raw)
                    except Exception:
                        return {"raw": raw}
        except Exception as exc:
            last_err = str(exc)
        time.sleep(0.5)
    raise RuntimeError(f"timed out waiting for {url}: {last_err}")


def make_seed_png(width: int = 256, height: int = 256) -> bytes:
    """Create a distinct multi-color geometric PNG using pure Python stdlib."""
    rows = bytearray()
    for y in range(height):
        rows.append(0)  # filter type None
        for x in range(width):
            # Gradient background + bright geometric shapes for neural VAE test
            r = int(20 + (x * 180) // max(1, width - 1))
            g = int(45 + (y * 165) // max(1, height - 1))
            b = int(120 + ((width - 1 - x) * 110) // max(1, width - 1))
            dx, dy = x - width // 2, y - height // 2
            if dx * dx + dy * dy <= (min(width, height) // 4) ** 2:
                r, g, b = 245, 158, 11  # amber center disc
            elif (x // 32 + y // 32) % 2 == 0 and (x < 72 or y < 72):
                r, g, b = 94, 234, 212  # emerald accent tiles
            rows.extend((r & 0xFF, g & 0xFF, b & 0xFF))

    def chunk(ctype: bytes, payload: bytes) -> bytes:
        crc = zlib.crc32(ctype + payload) & 0xFFFFFFFF
        return struct.pack(">I", len(payload)) + ctype + payload + struct.pack(">I", crc)

    ihdr = struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
    idat = zlib.compress(bytes(rows), level=6)
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", ihdr)
        + chunk(b"IDAT", idat)
        + chunk(b"IEND", b"")
    )


def inspect_png(data: bytes) -> dict:
    """Pure-stdlib PNG validator returning structure, dimensions, and pixel diversity."""
    if len(data) < 24 or data[:8] != b"\x89PNG\r\n\x1a\n":
        raise ValueError("missing PNG magic bytes")

    pos = 8
    width = height = bit_depth = color_type = None
    idat_chunks: list[bytes] = []
    saw_iend = False

    while pos + 12 <= len(data):
        length = struct.unpack(">I", data[pos : pos + 4])[0]
        ctype = data[pos + 4 : pos + 8]
        cdata = data[pos + 8 : pos + 8 + length]
        pos += 12 + length
        if ctype == b"IHDR":
            width, height, bit_depth, color_type, comp, filt, _interlace = struct.unpack(
                ">IIBBBBB", cdata
            )
            if comp != 0 or filt != 0:
                raise ValueError(f"unexpected PNG compression/filter: {comp}/{filt}")
        elif ctype == b"IDAT":
            idat_chunks.append(cdata)
        elif ctype == b"IEND":
            saw_iend = True
            break

    if not saw_iend or not width or not height or not idat_chunks:
        raise ValueError("incomplete PNG structure")

    raw = zlib.decompress(b"".join(idat_chunks))
    channels = {0: 1, 2: 3, 3: 1, 4: 2, 6: 4}.get(color_type, 3)
    bpp = max(1, (bit_depth * channels + 7) // 8)
    stride = width * bpp
    expected_len = height * (1 + stride)

    unique_samples: set[bytes] = set()
    non_zero = 0

    if len(raw) == expected_len:
        prev = bytearray(stride)
        for y in range(height):
            row_start = y * (1 + stride)
            ftype = raw[row_start]
            scan = bytearray(raw[row_start + 1 : row_start + 1 + stride])
            if ftype == 1:
                for i in range(bpp, stride):
                    scan[i] = (scan[i] + scan[i - bpp]) & 0xFF
            elif ftype == 2:
                for i in range(stride):
                    scan[i] = (scan[i] + prev[i]) & 0xFF
            elif ftype == 3:
                for i in range(stride):
                    left = scan[i - bpp] if i >= bpp else 0
                    scan[i] = (scan[i] + ((left + prev[i]) >> 1)) & 0xFF
            elif ftype == 4:
                for i in range(stride):
                    a = scan[i - bpp] if i >= bpp else 0
                    b = prev[i]
                    c = prev[i - bpp] if i >= bpp else 0
                    p = a + b - c
                    pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
                    pr = a if (pa <= pb and pa <= pc) else (b if pb <= pc else c)
                    scan[i] = (scan[i] + pr) & 0xFF
            prev = scan
            if y % 4 == 0:
                for x in range(0, stride, bpp * 4):
                    px = bytes(scan[x : x + min(bpp, 3)])
                    unique_samples.add(px)
                    if any(px):
                        non_zero += 1
                    if len(unique_samples) >= 64:
                        break
    else:
        for i in range(0, len(raw), max(1, len(raw) // 1024)):
            sample = raw[i : i + 3]
            unique_samples.add(sample)
            if any(sample):
                non_zero += 1

    return {
        "valid_magic": True,
        "bytes": len(data),
        "width": width,
        "height": height,
        "bit_depth": bit_depth,
        "color_type": color_type,
        "unique_sampled_colors": len(unique_samples),
        "non_zero_pixels": non_zero,
        "non_blank": non_zero > 0,
    }


def start_stub_router_ollama() -> tuple[http.server.ThreadingHTTPServer, str]:
    """Minimal loopback stub for router/ollama endpoints so skills/free-stack.json
    can verify the real ComfyUI step without failing earlier steps."""

    class StubHandler(http.server.BaseHTTPRequestHandler):
        def do_GET(self) -> None:
            if self.path == "/health/liveliness":
                body = b'{"status":"alive"}'
            elif self.path == "/api/tags":
                body = b'{"models":[]}'
            else:
                body = b'{"ok":true}'
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def log_message(self, fmt: str, *args: object) -> None:
            pass

    srv = http.server.ThreadingHTTPServer(("127.0.0.1", 0), StubHandler)
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    return srv, f"http://127.0.0.1:{srv.server_port}"


def extract_skill_step_body(run_resp: dict, step_id: str) -> tuple[int, dict]:
    result = run_resp.get("result") or run_resp
    steps = result.get("steps") or []
    for step in steps:
        if step.get("id") == step_id:
            out = step.get("output") or {}
            status = int(out.get("status", 0))
            body = out.get("body", "")
            parsed = json.loads(body) if isinstance(body, str) and body.strip().startswith("{") else {"raw": body}
            return status, parsed
    raise RuntimeError(f"step {step_id!r} not found in skill run response: {run_resp}")


def run_mcp_comfy_probe(exe: Path, home: Path, env: dict) -> dict:
    """Verify OSminiAI MCP http_fetch reaches live ComfyUI /system_stats."""
    proc = subprocess.Popen(
        [str(exe), "--home", str(home), "--no-update-check", "--no-mini", "mcp"],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        env=env,
        text=True,
    )
    try:
        msgs = [
            {
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {
                    "protocolVersion": "2024-11-05",
                    "capabilities": {},
                    "clientInfo": {"name": "linux-comfyui-test", "version": "1"},
                },
            },
            {
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {
                    "name": "http_fetch",
                    "arguments": {
                        "url": f"{COMFY_BASE}/system_stats",
                        "extract_text": False,
                    },
                },
            },
        ]
        payload = "".join(json.dumps(m) + "\n" for m in msgs)
        stdout, stderr = proc.communicate(payload, timeout=30)
        lines = [ln for ln in stdout.splitlines() if ln.strip()]
        if len(lines) < 2:
            return {"ok": False, "error": f"incomplete MCP output: {stdout} {stderr}"}
        call_resp = json.loads(lines[1])
        content = call_resp.get("result", {}).get("content", [])
        text = content[0].get("text", "") if content else ""
        parsed = json.loads(text) if text.strip().startswith("{") else {"raw": text}
        return {
            "ok": not call_resp.get("result", {}).get("isError", False) and parsed.get("status") == 200,
            "http_status": parsed.get("status"),
            "bytes": parsed.get("bytes"),
        }
    finally:
        if proc.poll() is None:
            proc.kill()


def main() -> None:
    if len(sys.argv) < 5:
        raise SystemExit(
            "usage: test-linux-comfyui.py <osminiai_bin> <comfyui_dir> <comfy_python> <out_dir>"
        )

    exe = Path(sys.argv[1]).resolve()
    comfy_dir = Path(sys.argv[2]).resolve()
    # Preserve the venv's bin/python symlink so Python finds its pyvenv.cfg.
    comfy_py = Path(os.path.abspath(sys.argv[3]))
    out_dir = Path(sys.argv[4]).resolve()
    out_dir.mkdir(parents=True, exist_ok=True)
    home = out_dir / "osminiai-home"
    home.mkdir(parents=True, exist_ok=True)
    repo_root = Path(__file__).resolve().parent.parent

    env = dict(os.environ)
    env["OSMINIAI_HOME"] = str(home)
    env["OSMINIAI_AUTOSTART_FREE_STACK"] = "0"

    ui_port = pick_free_port()
    ui_base = f"http://127.0.0.1:{ui_port}"

    report: dict = {
        "arch": platform.machine(),
        "platform": platform.platform(),
        "osminiai_bin": str(exe),
        "osminiai_version": subprocess.check_output([str(exe), "--version"], text=True).strip(),
        "comfyui_dir": str(comfy_dir),
        "comfyui_url": COMFY_BASE,
        "checks": {},
    }

    if (comfy_dir / ".git").exists():
        try:
            report["comfyui_commit"] = subprocess.check_output(
                ["git", "-C", str(comfy_dir), "rev-parse", "HEAD"], text=True
            ).strip()
        except Exception:
            pass

    osminiai_log = (out_dir / "osminiai-server.log").open("w", encoding="utf-8")
    comfy_log = (out_dir / "comfyui.log").open("w", encoding="utf-8")
    osminiai_proc: subprocess.Popen | None = None
    comfy_proc: subprocess.Popen | None = None
    stub_srv: http.server.ThreadingHTTPServer | None = None

    try:
        # 1. Boot real OSminiAI server
        osminiai_proc = subprocess.Popen(
            [
                str(exe),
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
            cwd=str(repo_root),
            stdout=osminiai_log,
            stderr=subprocess.STDOUT,
            text=True,
        )
        wait_http_200(f"{ui_base}/health", timeout=30.0, proc=osminiai_proc)
        report["checks"]["osminiai_server_boot"] = {"ok": True, "url": ui_base}

        # 2. Check /api/free-stack/status BEFORE ComfyUI starts
        st_code_before, status_before = http_json(f"{ui_base}/api/free-stack/status")
        report["checks"]["status_before_comfyui"] = {
            "http_status": st_code_before,
            "comfyui": status_before.get("comfyui"),
            "ok": st_code_before == 200 and status_before.get("comfyui") is False,
        }

        # 3. Prepare colorful seed input PNG inside ComfyUI/input/
        seed_png = make_seed_png(256, 256)
        comfy_input_dir = comfy_dir / "input"
        comfy_input_dir.mkdir(parents=True, exist_ok=True)
        (comfy_input_dir / "osminiai_seed.png").write_bytes(seed_png)
        (out_dir / "comfyui-input.png").write_bytes(seed_png)

        # 4. Boot real ComfyUI on CPU (--cpu)
        t0 = time.time()
        comfy_proc = subprocess.Popen(
            [
                str(comfy_py),
                "main.py",
                "--cpu",
                "--listen",
                "127.0.0.1",
                "--port",
                str(COMFY_PORT),
                "--disable-auto-launch",
            ],
            cwd=str(comfy_dir),
            env=dict(os.environ, VIRTUAL_ENV=str(comfy_py.parent.parent)),
            stdout=comfy_log,
            stderr=subprocess.STDOUT,
            text=True,
        )
        sys_stats = wait_http_200(f"{COMFY_BASE}/system_stats", timeout=180.0, proc=comfy_proc)
        report["checks"]["comfyui_cpu_boot"] = {
            "ok": True,
            "startup_secs": round(time.time() - t0, 2),
            "system": sys_stats.get("system", {}),
            "devices": sys_stats.get("devices", []),
        }

        # 5. Verify OSminiAI's real /api/free-stack/status detects live ComfyUI
        st_code_after, status_after = http_json(f"{ui_base}/api/free-stack/status")
        report["checks"]["status_after_comfyui"] = {
            "http_status": st_code_after,
            "comfyui": status_after.get("comfyui"),
            "ok": st_code_after == 200 and status_after.get("comfyui") is True,
        }

        # 6. Import and run OSminiAI's real built-in skills/free-stack.json skill
        stub_srv, stub_base = start_stub_router_ollama()
        free_stack_skill = json.loads((repo_root / "skills" / "free-stack.json").read_text(encoding="utf-8"))
        imp_code, imp_resp = http_json(
            f"{ui_base}/v1/skills/import",
            {"skill": free_stack_skill, "overwrite": True},
        )
        run_fs_code, run_fs_resp = http_json(
            f"{ui_base}/v1/skills/free-stack/run",
            {
                "vars": {
                    "router_url": stub_base,
                    "ollama_url": stub_base,
                    "comfyui_url": COMFY_BASE,
                    "notes": "free-stack-status.json",
                }
            },
            timeout=30.0,
        )
        vfs_fs_code, vfs_fs_resp = http_json(
            f"{ui_base}/v1/vfs/file?path={urllib.parse.quote('free-stack-status.json')}"
        )
        note_json = {}
        if vfs_fs_code == 200 and isinstance(vfs_fs_resp.get("content"), str):
            try:
                note_json = json.loads(vfs_fs_resp["content"])
            except Exception:
                pass
        report["checks"]["builtin_free_stack_skill"] = {
            "import_http": imp_code,
            "import_ok": imp_resp.get("ok"),
            "run_http": run_fs_code,
            "run_ok": bool((run_fs_resp.get("result") or {}).get("ok")),
            "comfyui_status_in_note": note_json.get("comfyui_status"),
            "ok": (
                imp_code == 200
                and run_fs_code == 200
                and bool((run_fs_resp.get("result") or {}).get("ok"))
                and str(note_json.get("comfyui_status")) == "200"
            ),
        }

        # 7. Register OSminiAI ComfyUI workflow skills (the real OSminiAI skill + http_fetch path)
        skills_to_save = [
            {
                "name": "comfyui-object-info",
                "description": "Inspect ComfyUI VAELoader nodes through OSminiAI",
                "inputs": {
                    "comfyui_url": {"type": "string", "required": False, "default": COMFY_BASE},
                },
                "snapshot_before": False,
                "rollback_on_error": False,
                "steps": [
                    {
                        "id": "vae_info",
                        "action": "http_fetch",
                        "args": {
                            "url": "{{comfyui_url}}/object_info/VAELoader",
                            "extract_text": False,
                        },
                    }
                ],
            },
            {
                "name": "comfyui-submit",
                "description": "Submit a ComfyUI prompt graph through OSminiAI",
                "inputs": {
                    "comfyui_url": {"type": "string", "required": False, "default": COMFY_BASE},
                    "prompt_json": {"type": "string", "required": True},
                },
                "snapshot_before": False,
                "rollback_on_error": False,
                "steps": [
                    {
                        "id": "submit",
                        "action": "http_fetch",
                        "args": {
                            "method": "POST",
                            "url": "{{comfyui_url}}/prompt",
                            "headers": {"Content-Type": "application/json"},
                            "body": "{{prompt_json}}",
                            "extract_text": False,
                        },
                    }
                ],
            },
            {
                "name": "comfyui-history",
                "description": "Poll ComfyUI execution history through OSminiAI",
                "inputs": {
                    "comfyui_url": {"type": "string", "required": False, "default": COMFY_BASE},
                    "prompt_id": {"type": "string", "required": True},
                },
                "snapshot_before": False,
                "rollback_on_error": False,
                "steps": [
                    {
                        "id": "history",
                        "action": "http_fetch",
                        "args": {
                            "url": "{{comfyui_url}}/history/{{prompt_id}}",
                            "extract_text": False,
                        },
                    }
                ],
            },
            {
                "name": "comfyui-fetch-image",
                "description": "Download generated ComfyUI PNG into OSminiAI workspace",
                "inputs": {
                    "comfyui_url": {"type": "string", "required": False, "default": COMFY_BASE},
                    "filename": {"type": "string", "required": True},
                    "subfolder": {"type": "string", "required": False, "default": ""},
                    "img_type": {"type": "string", "required": False, "default": "output"},
                    "output_path": {"type": "string", "required": False, "default": "comfyui-generated.png"},
                },
                "snapshot_before": False,
                "rollback_on_error": False,
                "steps": [
                    {
                        "id": "download",
                        "action": "http_fetch",
                        "args": {
                            "url": "{{comfyui_url}}/view?filename={{filename}}&subfolder={{subfolder}}&type={{img_type}}",
                            "extract_text": False,
                            "response_base64": True,
                            "save_to": "{{output_path}}",
                        },
                    }
                ],
            },
        ]
        for skill in skills_to_save:
            code, resp = http_json(f"{ui_base}/v1/skills", {"skill": skill})
            if code != 200 or not resp.get("ok"):
                raise RuntimeError(f"failed saving skill {skill['name']}: {code} {resp}")

        # 8. Query VAELoader via OSminiAI skill to confirm TAESD availability
        oi_code, oi_resp = http_json(f"{ui_base}/v1/skills/comfyui-object-info/run", {"vars": {}})
        oi_http, oi_body = extract_skill_step_body(oi_resp, "vae_info")
        vae_choices: list[str] = []
        try:
            vae_choices = oi_body["VAELoader"]["input"]["required"]["vae_name"][0]
        except Exception:
            pass
        has_taesd = "taesd" in vae_choices

        checkpoints = sorted(
            p.name for p in (comfy_dir / "models" / "checkpoints").glob("*")
            if p.is_file() and p.suffix.lower() in (".safetensors", ".ckpt")
        )
        checkpoint = "segmind-vega.safetensors" if "segmind-vega.safetensors" in checkpoints else next(iter(checkpoints), None)
        if checkpoint:
            workflow_mode = "diffusion-checkpoint-cpu"
            prompt_graph = {
                "1": {"class_type": "CheckpointLoaderSimple", "inputs": {"ckpt_name": checkpoint}},
                "2": {
                    "class_type": "CLIPTextEncode",
                    "inputs": {"text": "a red apple on a wooden table, crisp studio lighting", "clip": ["1", 1]},
                },
                "3": {"class_type": "CLIPTextEncode", "inputs": {"text": "blurry", "clip": ["1", 1]}},
                "4": {
                    "class_type": "EmptyLatentImage",
                    "inputs": {"width": 256, "height": 256, "batch_size": 1},
                },
                "5": {
                    "class_type": "KSampler",
                    "inputs": {
                        "model": ["1", 0], "positive": ["2", 0], "negative": ["3", 0],
                        "latent_image": ["4", 0], "steps": 2, "cfg": 1.5,
                        "sampler_name": "euler", "scheduler": "normal", "denoise": 1.0, "seed": 42,
                    },
                },
                "6": {"class_type": "VAEDecode", "inputs": {"samples": ["5", 0], "vae": ["1", 2]}},
                "7": {
                    "class_type": "SaveImage",
                    "inputs": {"filename_prefix": "osminiai_cpu_diffusion", "images": ["6", 0]},
                },
            }
            save_node_id = "7"
        elif has_taesd:
            workflow_mode = "taesd-neural-vae-cpu"
            prompt_graph = {
                "1": {
                    "class_type": "LoadImage",
                    "inputs": {"image": "osminiai_seed.png"},
                },
                "2": {
                    "class_type": "VAELoader",
                    "inputs": {"vae_name": "taesd"},
                },
                "3": {
                    "class_type": "VAEEncode",
                    "inputs": {"pixels": ["1", 0], "vae": ["2", 0]},
                },
                "4": {
                    "class_type": "VAEDecode",
                    "inputs": {"samples": ["3", 0], "vae": ["2", 0]},
                },
                "5": {
                    "class_type": "SaveImage",
                    "inputs": {"filename_prefix": "osminiai_cpu_taesd", "images": ["4", 0]},
                },
            }
            save_node_id = "5"
        else:
            workflow_mode = "builtin-image-graph-cpu"
            prompt_graph = {
                "1": {
                    "class_type": "EmptyImage",
                    "inputs": {"width": 256, "height": 256, "batch_size": 1, "color": 0x1E6B7B},
                },
                "2": {
                    "class_type": "EmptyImage",
                    "inputs": {"width": 256, "height": 256, "batch_size": 1, "color": 0xF59E0B},
                },
                "3": {
                    "class_type": "ImageBlend",
                    "inputs": {
                        "image1": ["1", 0],
                        "image2": ["2", 0],
                        "blend_factor": 0.45,
                        "blend_mode": "normal",
                    },
                },
                "4": {
                    "class_type": "SaveImage",
                    "inputs": {"filename_prefix": "osminiai_cpu_builtin", "images": ["3", 0]},
                },
            }
            save_node_id = "4"

        report["checks"]["comfyui_model_probe"] = {
            "ok": oi_code == 200 and oi_http == 200,
            "vae_choices": vae_choices[:20],
            "has_taesd": has_taesd,
            "checkpoint": checkpoint,
            "workflow_mode": workflow_mode,
        }

        # 9. Submit workflow through OSminiAI skill comfyui-submit
        gen_t0 = time.time()
        sub_code, sub_resp = http_json(
            f"{ui_base}/v1/skills/comfyui-submit/run",
            {"vars": {"prompt_json": json.dumps({"prompt": prompt_graph})}},
            timeout=30.0,
        )
        sub_http, sub_body = extract_skill_step_body(sub_resp, "submit")
        prompt_id = sub_body.get("prompt_id")
        if sub_code != 200 or sub_http != 200 or not prompt_id:
            raise RuntimeError(f"ComfyUI submit via OSminiAI failed: {sub_code} {sub_http} {sub_body}")

        # 10. Poll history through OSminiAI skill comfyui-history
        image_entry = None
        poll_deadline = time.time() + 300.0
        history_status = None
        while time.time() < poll_deadline:
            if comfy_proc.poll() is not None:
                raise RuntimeError(f"ComfyUI exited during generation with code {comfy_proc.returncode}")
            h_code, h_resp = http_json(
                f"{ui_base}/v1/skills/comfyui-history/run",
                {"vars": {"prompt_id": prompt_id}},
                timeout=30.0,
            )
            h_http, h_body = extract_skill_step_body(h_resp, "history")
            if h_code == 200 and h_http == 200 and prompt_id in h_body:
                entry = h_body[prompt_id]
                history_status = entry.get("status", {})
                if history_status.get("status_str") == "error":
                    raise RuntimeError(f"ComfyUI workflow error: {json.dumps(history_status)[:1500]}")
                outputs = entry.get("outputs", {})
                node_out = outputs.get(save_node_id, {})
                imgs = node_out.get("images", [])
                if imgs:
                    image_entry = imgs[0]
                    break
            time.sleep(0.75)

        if not image_entry:
            raise RuntimeError(f"ComfyUI prompt {prompt_id} did not produce an output image before timeout")

        gen_secs = round(time.time() - gen_t0, 2)

        # 11. Fetch generated PNG into OSminiAI workspace via OSminiAI skill comfyui-fetch-image
        fetch_code, fetch_resp = http_json(
            f"{ui_base}/v1/skills/comfyui-fetch-image/run",
            {
                "vars": {
                    "filename": urllib.parse.quote(image_entry["filename"], safe=""),
                    "subfolder": urllib.parse.quote(image_entry.get("subfolder", ""), safe=""),
                    "img_type": urllib.parse.quote(image_entry.get("type", "output"), safe=""),
                    "output_path": "comfyui-generated.png",
                }
            },
            timeout=30.0,
        )
        fetch_http, _ = extract_skill_step_body(fetch_resp, "download")

        # 12. Verify saved PNG via OSminiAI VFS API and workspace file bytes
        vfs_img_code, vfs_img_resp = http_json(
            f"{ui_base}/v1/vfs/file?path={urllib.parse.quote('comfyui-generated.png')}"
        )
        ws_png_path = home / "sessions" / "default" / "workspace" / "comfyui-generated.png"
        if not ws_png_path.is_file():
            raise RuntimeError(f"OSminiAI did not write generated PNG to workspace: {ws_png_path}")
        png_bytes = ws_png_path.read_bytes()
        out_png_path = out_dir / "comfyui-generated.png"
        shutil.copy2(ws_png_path, out_png_path)
        png_info = inspect_png(png_bytes)

        vfs_hex_matches = (
            vfs_img_code == 200
            and vfs_img_resp.get("encoding") == "hex"
            and vfs_img_resp.get("bytes") == len(png_bytes)
            and bytes.fromhex(vfs_img_resp.get("content", ""))[:8] == b"\x89PNG\r\n\x1a\n"
        )

        report["checks"]["comfyui_generation_via_osminiai"] = {
            "ok": (
                fetch_code == 200
                and fetch_http == 200
                and png_info["valid_magic"]
                and png_info["width"] >= 64
                and png_info["height"] >= 64
                and png_info["non_blank"]
                and vfs_hex_matches
            ),
            "workflow_mode": workflow_mode,
            "prompt_id": prompt_id,
            "checkpoint": checkpoint,
            "generation_secs": gen_secs,
            "comfy_output": image_entry,
            "vfs_api_verified": vfs_hex_matches,
            "artifact_png": str(out_png_path),
            "png": png_info,
        }

        # 13. Verify OSminiAI MCP http_fetch against live ComfyUI
        report["checks"]["mcp_comfyui_probe"] = run_mcp_comfy_probe(exe, home, env)

    except Exception as exc:
        report["error"] = str(exc)
    finally:
        if stub_srv is not None:
            stub_srv.shutdown()
        for proc in (comfy_proc, osminiai_proc):
            if proc is not None and proc.poll() is None:
                proc.terminate()
                try:
                    proc.wait(timeout=10)
                except Exception:
                    proc.kill()
        comfy_log.close()
        osminiai_log.close()

    all_ok = "error" not in report and all(
        bool(c.get("ok")) for c in report["checks"].values()
    )
    report["ok"] = all_ok
    report_path = out_dir / "linux-comfyui-report.json"
    report_path.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    print(json.dumps(report, indent=2))
    sys.exit(0 if all_ok else 1)


if __name__ == "__main__":
    main()
