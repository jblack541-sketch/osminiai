#!/usr/bin/env python3
"""Real Linux X11 desktop control end-to-end verification runner.

Runs against an X11 display (e.g. under xvfb-run) and proves:
  (a) Unapproved desktop_windows / desktop_screenshot / input calls are REFUSED
      (both with power off and with power on prior to per-action owner approval),
      and forbidden executables (python3, bash, xterm) are rejected by host desktop-add.
  (b) After owner approval, desktop_screenshot returns a valid, non-blank PNG
      (saved as an artifact) and single-use approval prevents replay.
  (c) desktop_windows discovers a real native GUI Entry window while excluding
      running terminal windows (xterm).
  (d) After owner approvals, desktop_click, desktop_type, desktop_key ("Enter"),
      and desktop_scroll deliver real input to the GUI window and the typed text
      recorded by the window matches exactly.
  (e) Wayland and XWayland sessions return clear unsupported messages suggesting X11.
"""

import base64
import json
import os
import re
import shutil
import struct
import subprocess
import sys
import time
import zlib
from pathlib import Path

GUI_TARGET_C = r"""
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include <X11/Xlib.h>
#include <X11/Xatom.h>
#include <tcl.h>
#include <tk.h>

static const char *g_out_path = NULL;
static const char *g_ret_path = NULL;

static int write_text_cmd(ClientData cd, Tcl_Interp *interp, int objc, Tcl_Obj *const objv[]) {
    (void)cd;
    if (objc != 3) {
        Tcl_WrongNumArgs(interp, 1, objv, "kind text");
        return TCL_ERROR;
    }
    const char *kind = Tcl_GetString(objv[1]);
    const char *text = Tcl_GetString(objv[2]);
    const char *path = (strcmp(kind, "return") == 0) ? g_ret_path : g_out_path;
    if (path) {
        FILE *f = fopen(path, "wb");
        if (f) {
            fwrite(text, 1, strlen(text), f);
            fclose(f);
        }
    }
    return TCL_OK;
}

static void set_net_wm_pid(Tk_Window tkwin) {
    Tk_MakeWindowExist(tkwin);
    Display *dpy = Tk_Display(tkwin);
    Window win = Tk_WindowId(tkwin);
    if (!dpy || !win) return;
    Atom pid_atom = XInternAtom(dpy, "_NET_WM_PID", False);
    unsigned long pid = (unsigned long)getpid();

    /* Stamp _NET_WM_PID on Tk's "." window and its immediate Tk wrapper window
       (stopping before root so WM frames / root are never modified). */
    Window cur = win;
    for (int depth = 0; depth < 2 && cur != 0; depth++) {
        XChangeProperty(dpy, cur, pid_atom, XA_CARDINAL, 32, PropModeReplace,
                        (unsigned char *)&pid, 1);
        Window root = 0, parent = 0, *children = NULL;
        unsigned int nchildren = 0;
        if (!XQueryTree(dpy, cur, &root, &parent, &children, &nchildren)) {
            break;
        }
        if (children) XFree(children);
        if (parent == 0 || parent == root) {
            break;
        }
        cur = parent;
    }
    XFlush(dpy);
}

int main(int argc, char **argv) {
    if (argc < 3) {
        fprintf(stderr, "usage: %s <out_path> <return_path>\n", argv[0]);
        return 2;
    }
    g_out_path = argv[1];
    g_ret_path = argv[2];

    Tcl_FindExecutable(argv[0]);
    Tcl_Interp *interp = Tcl_CreateInterp();
    if (Tcl_Init(interp) != TCL_OK || Tk_Init(interp) != TCL_OK) {
        fprintf(stderr, "Tcl/Tk init error: %s\n", Tcl_GetStringResult(interp));
        return 1;
    }

    Tcl_CreateObjCommand(interp, "save_typed", write_text_cmd, NULL, NULL);

    const char *setup_script =
        "wm withdraw .\n"
        "wm title . {Linux Desktop Control Target}\n"
        "wm geometry . 540x280+140+110\n"
        ". configure -bg #1e3a5f\n"
        "label .hdr -text {Linux Desktop Control E2E Target} -bg #1e3a5f -fg #65edbb -font {Helvetica 16 bold}\n"
        "pack .hdr -pady {28 14}\n"
        "entry .e -width 36 -bg #ffffff -fg #111111 -font {Helvetica 14} -insertbackground #111111\n"
        "pack .e -padx 24 -pady 18 -ipady 10\n"
        "label .sub -text {Verified X11 input and screenshot target} -bg #1e3a5f -fg #ffd166 -font {Helvetica 11}\n"
        "pack .sub -pady {8 20}\n"
        "bind .e <KeyRelease> { save_typed change [.e get] }\n"
        "bind .e <Return> { save_typed return [.e get] }\n"
        "update idletasks\n";

    if (Tcl_Eval(interp, setup_script) != TCL_OK) {
        fprintf(stderr, "Tk setup error: %s\n", Tcl_GetStringResult(interp));
        return 1;
    }

    Tk_Window mainwin = Tk_MainWindow(interp);
    if (mainwin) {
        set_net_wm_pid(mainwin);
    }

    if (Tcl_Eval(interp, "wm deiconify .\nupdate\nfocus -force .e\n") != TCL_OK) {
        fprintf(stderr, "Tk map error: %s\n", Tcl_GetStringResult(interp));
        return 1;
    }

    if (mainwin) {
        set_net_wm_pid(mainwin);
    }

    Tk_MainLoop();
    return 0;
}
"""


def compile_gui_target(build_dir: Path) -> Path:
    build_dir.mkdir(parents=True, exist_ok=True)
    src = build_dir / "gui_entry_target.c"
    out_bin = build_dir / "gui-entry-target"
    src.write_text(GUI_TARGET_C, encoding="utf-8")

    flag_candidates = []
    for pkg_set in (["tk", "x11"], ["tk8.6", "x11"]):
        p = subprocess.run(
            ["pkg-config", "--cflags", "--libs", *pkg_set],
            text=True,
            capture_output=True,
        )
        if p.returncode == 0 and p.stdout.strip():
            flag_candidates.append(p.stdout.strip().split())
    flag_candidates.append(
        ["-I/usr/include/tcl8.6", "-I/usr/include/tcl", "-ltk8.6", "-ltcl8.6", "-lX11"]
    )

    last_err = ""
    for flags in flag_candidates:
        cmd = ["gcc", "-O2", "-Wall", "-Wextra", str(src), "-o", str(out_bin), *flags]
        p = subprocess.run(cmd, text=True, capture_output=True)
        if p.returncode == 0 and out_bin.is_file():
            return out_bin.resolve()
        last_err = p.stderr.strip() or p.stdout.strip()
    raise RuntimeError(f"failed to compile gui-entry-target: {last_err}")


def inspect_png(data: bytes) -> dict:
    """Pure-stdlib PNG decoder & non-blank validator."""
    if len(data) < 24 or data[:8] != b"\x89PNG\r\n\x1a\n":
        raise ValueError("missing PNG signature")

    pos = 8
    width = height = bit_depth = color_type = None
    idat_chunks = []
    saw_iend = False

    while pos + 12 <= len(data):
        length = struct.unpack(">I", data[pos : pos + 4])[0]
        ctype = data[pos + 4 : pos + 8]
        cdata = data[pos + 8 : pos + 8 + length]
        pos += 12 + length
        if ctype == b"IHDR":
            width, height, bit_depth, color_type, comp, filt, interlace = struct.unpack(
                ">IIBBBBB", cdata
            )
            if comp != 0 or filt != 0:
                raise ValueError(f"unexpected PNG compression/filter: {comp}/{filt}")
            if interlace != 0:
                # Still valid PNG; count decompressed entropy if interlaced.
                pass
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

    unique_samples = set()
    non_zero = 0

    if len(raw) == expected_len:
        prev = bytearray(stride)
        for y in range(height):
            row_start = y * (1 + stride)
            ftype = raw[row_start]
            scan = bytearray(raw[row_start + 1 : row_start + 1 + stride])
            if ftype == 1:  # Sub
                for i in range(bpp, stride):
                    scan[i] = (scan[i] + scan[i - bpp]) & 0xFF
            elif ftype == 2:  # Up
                for i in range(stride):
                    scan[i] = (scan[i] + prev[i]) & 0xFF
            elif ftype == 3:  # Average
                for i in range(stride):
                    left = scan[i - bpp] if i >= bpp else 0
                    scan[i] = (scan[i] + ((left + prev[i]) >> 1)) & 0xFF
            elif ftype == 4:  # Paeth
                for i in range(stride):
                    a = scan[i - bpp] if i >= bpp else 0
                    b = prev[i]
                    c = prev[i - bpp] if i >= bpp else 0
                    p = a + b - c
                    pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
                    pr = a if (pa <= pb and pa <= pc) else (b if pb <= pc else c)
                    scan[i] = (scan[i] + pr) & 0xFF
            prev = scan
            # Sample every 4th row and 4th pixel for fast, thorough color check.
            if y % 4 == 0:
                for x in range(0, stride, bpp * 4):
                    px = bytes(scan[x : x + min(bpp, 3)])
                    unique_samples.add(px)
                    if any(px):
                        non_zero += 1
                    if len(unique_samples) >= 32:
                        break
    else:
        for i in range(0, len(raw), max(1, len(raw) // 1024)):
            unique_samples.add(raw[i : i + 3])
            if any(raw[i : i + 3]):
                non_zero += 1

    return {
        "bytes": len(data),
        "width": width,
        "height": height,
        "bit_depth": bit_depth,
        "color_type": color_type,
        "unique_sampled_colors": len(unique_samples),
        "non_blank": len(unique_samples) >= 3 and non_zero > 0,
    }


class McpClient:
    def __init__(self, exe: Path, home: Path, env: dict):
        self.proc = subprocess.Popen(
            [str(exe), "--home", str(home), "--no-update-check", "--no-mini", "mcp"],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            env=env,
            text=True,
        )
        self._id = 0
        resp = self._send(
            "initialize",
            {
                "protocolVersion": "2024-11-05",
                "capabilities": {},
                "clientInfo": {"name": "linux-desktop-e2e", "version": "1"},
            },
        )
        if "error" in resp:
            raise RuntimeError(f"MCP initialize failed: {resp}")

    def _send(self, method: str, params: dict) -> dict:
        self._id += 1
        msg = json.dumps(
            {"jsonrpc": "2.0", "id": self._id, "method": method, "params": params}
        )
        assert self.proc.stdin is not None and self.proc.stdout is not None
        self.proc.stdin.write(msg + "\n")
        self.proc.stdin.flush()
        line = self.proc.stdout.readline()
        if not line:
            err = self.proc.stderr.read() if self.proc.stderr else ""
            raise RuntimeError(f"MCP server closed unexpectedly: {err}")
        return json.loads(line)

    def call_tool(self, name: str, arguments: dict) -> tuple[bool, list]:
        resp = self._send("tools/call", {"name": name, "arguments": arguments})
        if "error" in resp:
            raise RuntimeError(f"JSON-RPC error calling {name}: {resp}")
        res = resp["result"]
        return bool(res.get("isError", False)), res.get("content", [])

    def close(self):
        if self.proc.stdin:
            try:
                self.proc.stdin.close()
            except Exception:
                pass
        try:
            self.proc.wait(timeout=5)
        except Exception:
            self.proc.kill()


def host_cmd(exe: Path, home: Path, env: dict, *args: str) -> subprocess.CompletedProcess:
    return subprocess.run(
        [str(exe), "--home", str(home), "--no-update-check", "host", *args],
        env=env,
        text=True,
        capture_output=True,
        timeout=30,
    )


def extract_request_id(err_text: str) -> str:
    m = re.search(r"(desktop-[0-9a-fA-F-]+)", err_text)
    if not m:
        raise AssertionError(f"expected desktop approval ID in error, got: {err_text!r}")
    return m.group(1)


def approve_pending(exe: Path, home: Path, env: dict, req_id: str) -> dict:
    show = host_cmd(exe, home, env, "show")
    if show.returncode != 0:
        raise RuntimeError(f"host show failed: {show.stderr}")
    data = json.loads(show.stdout)
    pending_ids = [r["id"] for r in data.get("desktop", {}).get("requests", [])]
    if req_id not in pending_ids:
        raise AssertionError(f"request {req_id} not listed in host show: {pending_ids}")
    dec = host_cmd(exe, home, env, "decide", req_id, "allow")
    if dec.returncode != 0:
        raise RuntimeError(f"host decide allow failed: {dec.stderr}")
    return json.loads(dec.stdout)


def main() -> None:
    if len(sys.argv) < 3:
        raise SystemExit("usage: test-linux-desktop-control.py <osminiai_bin> <out_dir>")

    exe = Path(sys.argv[1]).resolve()
    out_dir = Path(sys.argv[2]).resolve()
    out_dir.mkdir(parents=True, exist_ok=True)
    home = out_dir / "home"
    home.mkdir(exist_ok=True)

    if not os.environ.get("DISPLAY"):
        raise SystemExit("DISPLAY is not set; run under xvfb-run or an X11 session")

    # Clean X11 environment (no WAYLAND_DISPLAY / XDG_SESSION_TYPE=wayland leakage).
    x11_env = dict(os.environ)
    x11_env.pop("WAYLAND_DISPLAY", None)
    x11_env["XDG_SESSION_TYPE"] = "x11"
    x11_env["OSMINIAI_HOME"] = str(home)

    report: dict = {
        "exe": str(exe),
        "display": x11_env["DISPLAY"],
        "checks": {},
    }

    procs: list[subprocess.Popen] = []
    mcp: McpClient | None = None

    try:
        # Paint a distinct non-black root background if xsetroot is present.
        if shutil.which("xsetroot"):
            subprocess.run(["xsetroot", "-solid", "#2b3a4a"], env=x11_env, check=False)

        # Start an EWMH window manager (openbox) if none is managing DISPLAY yet.
        wm_probe = subprocess.run(
            ["wmctrl", "-m"], env=x11_env, text=True, capture_output=True
        )
        if wm_probe.returncode != 0 and shutil.which("openbox"):
            wm_proc = subprocess.Popen(
                ["openbox"],
                env=x11_env,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            )
            procs.append(wm_proc)
            for _ in range(30):
                if (
                    subprocess.run(
                        ["wmctrl", "-m"], env=x11_env, capture_output=True
                    ).returncode
                    == 0
                ):
                    break
                time.sleep(0.1)

        # Build and launch our native Tk GUI target window + a forbidden xterm window.
        target_bin = compile_gui_target(out_dir / "bin")
        typed_file = out_dir / "typed-output.txt"
        return_file = out_dir / "return-pressed.txt"
        gui_proc = subprocess.Popen(
            [str(target_bin), str(typed_file), str(return_file)],
            env=x11_env,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        procs.append(gui_proc)

        xterm_launched = False
        if shutil.which("xterm"):
            xterm_proc = subprocess.Popen(
                ["xterm", "-title", "Forbidden Terminal Window", "-geometry", "50x10+720+420"],
                env=x11_env,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            )
            procs.append(xterm_proc)
            xterm_launched = True

        # Wait until our GUI window appears on X11.
        ready = False
        for _ in range(50):
            if gui_proc.poll() is not None:
                err = gui_proc.stderr.read() if gui_proc.stderr else ""
                raise RuntimeError(f"gui-entry-target exited early: {err}")
            probe = subprocess.run(
                ["wmctrl", "-lpG"], env=x11_env, text=True, capture_output=True
            )
            if "Linux Desktop Control Target" in probe.stdout:
                ready = True
                break
            time.sleep(0.15)
        if not ready:
            raise RuntimeError("GUI target window did not appear in wmctrl -lpG")

        mcp = McpClient(exe, home, x11_env)

        # (a1) Power OFF: all desktop_* calls must be refused.
        refused_power_off = {}
        for tool_name, tool_args in [
            ("desktop_windows", {}),
            ("desktop_screenshot", {}),
            ("desktop_type", {"target": "dummy", "text": "hello"}),
            ("desktop_click", {"target": "dummy", "x": 10, "y": 10}),
        ]:
            is_err, content = mcp.call_tool(tool_name, tool_args)
            txt = content[0].get("text", "") if content else ""
            refused_power_off[tool_name] = {
                "is_error": is_err,
                "text": txt,
                "refused": is_err and ("disabled or expired" in txt),
            }
        report["checks"]["unapproved_power_off"] = refused_power_off

        # (a2) Forbidden executables must be rejected by host desktop-add.
        forbidden_add = {}
        for candidate in ("/usr/bin/python3", "/bin/bash", "/usr/bin/xterm"):
            if Path(candidate).exists():
                p = host_cmd(exe, home, x11_env, "desktop-add", candidate)
                forbidden_add[candidate] = {
                    "exit_code": p.returncode,
                    "refused": p.returncode != 0,
                    "stderr": p.stderr.strip()[-200:],
                }
        report["checks"]["forbidden_desktop_add"] = forbidden_add

        # (a3) Power ON for screenshot, unapproved screenshot MUST be refused with approval ID.
        p_screen_on = host_cmd(exe, home, x11_env, "desktop", "screenshot")
        if p_screen_on.returncode != 0:
            raise RuntimeError(f"host desktop screenshot failed: {p_screen_on.stderr}")

        is_err, content = mcp.call_tool("desktop_screenshot", {})
        shot_err_text = content[0].get("text", "") if content else ""
        shot_req_id = extract_request_id(shot_err_text)
        report["checks"]["unapproved_screenshot_refused"] = {
            "is_error": is_err,
            "request_id": shot_req_id,
            "text": shot_err_text,
            "passed": is_err and ("human approval required" in shot_err_text),
        }

        # (b1) Approve screenshot and retry identically -> must return valid non-blank PNG.
        approve_pending(exe, home, x11_env, shot_req_id)
        is_err, content = mcp.call_tool("desktop_screenshot", {})
        if is_err or not content or content[0].get("type") != "image":
            raise AssertionError(f"approved desktop_screenshot failed: {is_err} {content}")
        png_bytes = base64.b64decode(content[0]["data"])
        shot_path = out_dir / "desktop-screenshot.png"
        shot_path.write_bytes(png_bytes)
        png_info = inspect_png(png_bytes)
        png_info["mime_type"] = content[0].get("mimeType")
        png_info["path"] = str(shot_path)
        png_info["passed"] = (
            content[0].get("mimeType") == "image/png" and png_info["non_blank"]
        )
        report["checks"]["approved_screenshot"] = png_info

        # (b2) Single-use check: immediate second screenshot must be refused again.
        is_err2, content2 = mcp.call_tool("desktop_screenshot", {})
        txt2 = content2[0].get("text", "") if content2 else ""
        report["checks"]["screenshot_single_use"] = {
            "is_error": is_err2,
            "text": txt2,
            "passed": is_err2 and ("human approval required" in txt2),
        }

        # (c) Add custom GUI binary, enable input power, list windows -> find real window & exclude xterm.
        p_add = host_cmd(exe, home, x11_env, "desktop-add", str(target_bin))
        if p_add.returncode != 0:
            raise RuntimeError(f"host desktop-add failed: {p_add.stderr}")
        p_in_on = host_cmd(exe, home, x11_env, "desktop", "input")
        if p_in_on.returncode != 0:
            raise RuntimeError(f"host desktop input failed: {p_in_on.stderr}")

        is_err, content = mcp.call_tool("desktop_windows", {})
        if is_err or not content:
            raise AssertionError(f"desktop_windows failed: {is_err} {content}")
        windows = json.loads(content[0]["text"])
        target_win = next(
            (w for w in windows if w.get("title") == "Linux Desktop Control Target"),
            None,
        )
        xterm_exposed = any(
            "xterm" in (w.get("exe", "").lower() + " " + w.get("class", "").lower())
            or w.get("title") == "Forbidden Terminal Window"
            for w in windows
        )
        report["checks"]["desktop_windows"] = {
            "count": len(windows),
            "windows": windows,
            "found_target": target_win is not None,
            "xterm_launched": xterm_launched,
            "xterm_excluded": not xterm_exposed,
            "passed": (target_win is not None) and (not xterm_exposed),
        }
        if target_win is None:
            raise AssertionError(f"target window not found in desktop_windows: {windows}")

        target_id = target_win["target"]
        left, top, right, bottom = target_win["bounds"]
        cx = (left + right) // 2
        cy = (top + bottom) // 2

        def gated_input(tool_name: str, args: dict) -> dict:
            err1, c1 = mcp.call_tool(tool_name, args)
            t1 = c1[0].get("text", "") if c1 else ""
            req_id = extract_request_id(t1)
            approve_pending(exe, home, x11_env, req_id)
            err2, c2 = mcp.call_tool(tool_name, args)
            t2 = c2[0].get("text", "") if c2 else ""
            return {
                "unapproved_refused": err1 and ("human approval required" in t1),
                "request_id": req_id,
                "approved_succeeded": (not err2) and ("Input submitted" in t2),
                "response": t2,
            }

        # (d) Click into the Entry box, type text, press Enter, and scroll.
        click_res = gated_input("desktop_click", {"target": target_id, "x": cx, "y": cy})
        expected_text = "Hello Linux X11 Control 2026!"
        type_res = gated_input(
            "desktop_type", {"target": target_id, "text": expected_text}
        )
        key_res = gated_input("desktop_key", {"target": target_id, "key": "Enter"})
        scroll_res = gated_input(
            "desktop_scroll", {"target": target_id, "x": cx, "y": cy, "steps": 2}
        )

        # Wait briefly for Tk event loop to flush files.
        deadline = time.time() + 3.0
        while time.time() < deadline and not (typed_file.is_file() and return_file.is_file()):
            time.sleep(0.1)

        typed_actual = typed_file.read_text(encoding="utf-8") if typed_file.is_file() else ""
        return_actual = return_file.read_text(encoding="utf-8") if return_file.is_file() else ""

        report["checks"]["desktop_input"] = {
            "click": click_res,
            "type": type_res,
            "key_enter": key_res,
            "scroll": scroll_res,
            "expected_text": expected_text,
            "typed_actual": typed_actual,
            "return_actual": return_actual,
            "passed": (
                click_res["unapproved_refused"]
                and click_res["approved_succeeded"]
                and type_res["unapproved_refused"]
                and type_res["approved_succeeded"]
                and key_res["unapproved_refused"]
                and key_res["approved_succeeded"]
                and scroll_res["unapproved_refused"]
                and scroll_res["approved_succeeded"]
                and typed_actual == expected_text
                and return_actual == expected_text
            ),
        }

        # Capture a post-typing screenshot artifact so reviewers can visually inspect the typed text.
        host_cmd(exe, home, x11_env, "desktop", "screenshot")
        _, c_after_req = mcp.call_tool("desktop_screenshot", {})
        after_req_id = extract_request_id(c_after_req[0]["text"])
        approve_pending(exe, home, x11_env, after_req_id)
        is_err_after, c_after = mcp.call_tool("desktop_screenshot", {})
        if not is_err_after and c_after and c_after[0].get("type") == "image":
            after_bytes = base64.b64decode(c_after[0]["data"])
            after_path = out_dir / "desktop-screenshot-after.png"
            after_path.write_bytes(after_bytes)
            report["checks"]["after_typing_screenshot"] = inspect_png(after_bytes)

        # (e) Wayland & XWayland detection checks (honest unsupported error suggesting X11).
        wayland_results = {}
        for label, extra in [
            ("wayland_only", {"DISPLAY": None, "WAYLAND_DISPLAY": "wayland-0", "XDG_SESSION_TYPE": "wayland"}),
            ("xwayland", {"DISPLAY": x11_env["DISPLAY"], "WAYLAND_DISPLAY": "wayland-0", "XDG_SESSION_TYPE": "wayland"}),
        ]:
            whome = out_dir / f"home-{label}"
            whome.mkdir(exist_ok=True)
            wenv = dict(x11_env)
            wenv["OSMINIAI_HOME"] = str(whome)
            for k, v in extra.items():
                if v is None:
                    wenv.pop(k, None)
                else:
                    wenv[k] = v
            host_cmd(exe, whome, wenv, "desktop", "screenshot")
            wmcp = McpClient(exe, whome, wenv)
            try:
                w_err, w_content = wmcp.call_tool("desktop_windows", {})
                w_txt = w_content[0].get("text", "") if w_content else ""
                wayland_results[label] = {
                    "is_error": w_err,
                    "text": w_txt,
                    "passed": w_err and ("Wayland" in w_txt) and ("X11" in w_txt),
                }
            finally:
                wmcp.close()
        report["checks"]["wayland_detection"] = wayland_results

        # (f) Turning desktop power off revokes active leases immediately.
        p_off = host_cmd(exe, home, x11_env, "desktop", "off")
        off_err, off_c = mcp.call_tool("desktop_windows", {})
        off_txt = off_c[0].get("text", "") if off_c else ""
        report["checks"]["power_off_revocation"] = {
            "off_exit": p_off.returncode,
            "is_error": off_err,
            "text": off_txt,
            "passed": p_off.returncode == 0 and off_err and ("disabled or expired" in off_txt),
        }

    finally:
        if mcp is not None:
            mcp.close()
        for p in reversed(procs):
            try:
                p.terminate()
                p.wait(timeout=3)
            except Exception:
                try:
                    p.kill()
                except Exception:
                    pass

    all_passed = (
        all(v["refused"] for v in report["checks"].get("unapproved_power_off", {}).values())
        and bool(report["checks"].get("unapproved_power_off"))
        and all(v["refused"] for v in report["checks"].get("forbidden_desktop_add", {}).values())
        and bool(report["checks"].get("forbidden_desktop_add"))
        and report["checks"].get("unapproved_screenshot_refused", {}).get("passed", False)
        and report["checks"].get("approved_screenshot", {}).get("passed", False)
        and report["checks"].get("screenshot_single_use", {}).get("passed", False)
        and report["checks"].get("desktop_windows", {}).get("passed", False)
        and report["checks"].get("desktop_input", {}).get("passed", False)
        and all(v["passed"] for v in report["checks"].get("wayland_detection", {}).values())
        and bool(report["checks"].get("wayland_detection"))
        and report["checks"].get("power_off_revocation", {}).get("passed", False)
    )
    report["all_passed"] = all_passed

    report_path = out_dir / "linux-desktop-control-report.json"
    report_path.write_text(json.dumps(report, indent=2), encoding="utf-8")
    print(json.dumps(report, indent=2))
    sys.exit(0 if all_passed else 1)


if __name__ == "__main__":
    main()
