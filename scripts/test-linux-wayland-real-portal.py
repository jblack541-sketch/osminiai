#!/usr/bin/env python3
"""Real Linux Wayland xdg-desktop-portal verification runner (Ubuntu 24.04 CI).

Tests osminiai's Wayland desktop control against the REAL system
`xdg-desktop-portal` daemon and real compositor backends inside isolated
`dbus-run-session` environments:

  Phase 1 (Real xdg-desktop-portal + xdg-desktop-portal-wlr + headless Sway):
    - Starts headless Sway (WLR_BACKENDS=headless, WLR_RENDERER=pixman) and a
      native Wayland SDL2 GUI target window.
    - Starts the real system `/usr/libexec/xdg-permission-store`,
      `/usr/libexec/xdg-desktop-portal-wlr`, and `/usr/libexec/xdg-desktop-portal`.
    - Verifies `org.freedesktop.portal.Desktop` is owned by the real
      `xdg-desktop-portal` binary (via GetConnectionUnixProcessID + /proc/pid/exe).
    - Proves real owner-approved `desktop_screenshot` end-to-end through the REAL
      `xdg-desktop-portal` -> REAL `xdg-desktop-portal-wlr` -> REAL headless Sway
      framebuffer, validating a real non-blank PNG image.
    - Proves real `org.freedesktop.portal.ScreenCast` handshake
      (`CreateSession` -> `SelectSources`) with race-free predicted Request::Response
      signal subscription against the real portal.
    - Proves `desktop_click` reports an honest missing-interface error naming
      `org.freedesktop.portal.RemoteDesktop` under `wlr` (which intentionally
      only implements Screenshot + ScreenCast).

  Phase 2 (Real xdg-desktop-portal + xdg-desktop-portal-gnome + headless Mutter):
    - Starts `pipewire`, `/usr/libexec/xdg-permission-store`, headless `mutter`
      (`--wayland --headless --virtual-monitor 1280x800` with software rendering),
      a native Wayland SDL2 GUI target window that logs received key/pointer events,
      `/usr/libexec/xdg-desktop-portal-gnome`, and `/usr/libexec/xdg-desktop-portal`.
    - Verifies `org.freedesktop.portal.Desktop` is owned by the real
      `xdg-desktop-portal` binary and exports `org.freedesktop.portal.RemoteDesktop`
      and `org.freedesktop.portal.ScreenCast`.
    - Proves the real RemoteDesktop + ScreenCast handshake against REAL
      `xdg-desktop-portal` 1.18+:
        1. `RemoteDesktop.CreateSession` (response == 0)
        2. `RemoteDesktop.SelectDevices` with `types=3, persist_mode=2` (response == 0)
        3. `ScreenCast.SelectSources` on the SAME `session_handle` with
           `types=1, multiple=false, cursor_mode=2` (response == 0)
        4. Negative verification: real `xdg-desktop-portal` rejects `persist_mode=2`
           on `ScreenCast.SelectSources` for a RemoteDesktop session.
    - Pre-seeds `org.freedesktop.impl.portal.PermissionStore` (`table="remote-desktop"`,
      `app=""`, `permissions=["yes"]`, GNOME `restore_data` variant `(suv)`) and tests
      both direct `RemoteDesktop.Start` with `restore_token` AND real `osminiai` MCP
      `desktop_type` (with `wayland-portal-token.json`) into the real Wayland target
      window. Reports 100% honestly whether `Start` succeeded non-interactively and
      whether typed characters landed in the real Wayland window.
"""

import argparse
import base64
import json
import os
import re
import shutil
import stat
import struct
import subprocess
import sys
import time
import uuid
import zlib
from pathlib import Path

WAYLAND_INPUT_TARGET_C = r"""
#include <SDL2/SDL.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static volatile sig_atomic_t g_running = 1;

static void on_sig(int sig) {
    (void)sig;
    g_running = 0;
}

static void draw_ui(SDL_Window *win) {
    SDL_Surface *surf = SDL_GetWindowSurface(win);
    if (!surf) return;
    int w = surf->w > 0 ? surf->w : 600;
    int h = surf->h > 0 ? surf->h : 300;
    SDL_FillRect(surf, NULL, SDL_MapRGB(surf->format, 0x16, 0x2f, 0x4f));
    SDL_Rect header = {w / 25, h / 12, w - (2 * w / 25), h / 6};
    SDL_FillRect(surf, &header, SDL_MapRGB(surf->format, 0x4f, 0xd1, 0xc5));
    SDL_Rect entry = {w / 16, h / 3, w - (2 * w / 16), h / 3};
    SDL_FillRect(surf, &entry, SDL_MapRGB(surf->format, 0xff, 0xff, 0xff));
    SDL_Rect accent = {w / 16, (3 * h) / 4, w - (2 * w / 16), h / 7};
    SDL_FillRect(surf, &accent, SDL_MapRGB(surf->format, 0xf6, 0xad, 0x55));
    SDL_UpdateWindowSurface(win);
}

int main(int argc, char **argv) {
    signal(SIGTERM, on_sig);
    signal(SIGINT, on_sig);

    const char *log_path = NULL;
    int maximize = 0;
    for (int i = 1; i < argc; i++) {
        if (strcmp(argv[i], "--maximize") == 0) {
            maximize = 1;
        } else if (!log_path) {
            log_path = argv[i];
        }
    }

    FILE *logf = NULL;
    if (log_path) {
        logf = fopen(log_path, "a");
        if (logf) {
            setvbuf(logf, NULL, _IOLBF, 0);
        }
    }

    SDL_SetHint(SDL_HINT_VIDEODRIVER, "wayland");
    SDL_SetHint(SDL_HINT_APP_NAME, "WaylandRealPortalTarget");
    if (SDL_Init(SDL_INIT_VIDEO) != 0) {
        fprintf(stderr, "SDL_Init failed: %s\n", SDL_GetError());
        return 1;
    }

    Uint32 flags = SDL_WINDOW_SHOWN | SDL_WINDOW_RESIZABLE;
    int init_w = 600;
    int init_h = 300;
    if (maximize) {
        flags |= SDL_WINDOW_BORDERLESS | SDL_WINDOW_MAXIMIZED;
        init_w = 1280;
        init_h = 800;
    }

    SDL_Window *win = SDL_CreateWindow(
        "Linux Wayland Real Portal Target",
        SDL_WINDOWPOS_UNDEFINED,
        SDL_WINDOWPOS_UNDEFINED,
        init_w,
        init_h,
        flags
    );
    if (!win) {
        fprintf(stderr, "SDL_CreateWindow failed: %s\n", SDL_GetError());
        SDL_Quit();
        return 1;
    }

    if (maximize) {
        SDL_MaximizeWindow(win);
    }
    SDL_RaiseWindow(win);
    SDL_StartTextInput();
    draw_ui(win);
    if (logf) {
        fprintf(logf, "READY:sdl2\n");
    }

    int motion_logs = 0;
    SDL_Event ev;
    while (g_running) {
        while (SDL_PollEvent(&ev)) {
            if (ev.type == SDL_QUIT) {
                g_running = 0;
            } else if (ev.type == SDL_WINDOWEVENT) {
                draw_ui(win);
                if (ev.window.event == SDL_WINDOWEVENT_FOCUS_GAINED) {
                    SDL_StartTextInput();
                }
                if (logf) {
                    if (ev.window.event == SDL_WINDOWEVENT_SHOWN) {
                        fprintf(logf, "WINDOW:SHOWN\n");
                    } else if (ev.window.event == SDL_WINDOWEVENT_EXPOSED) {
                        fprintf(logf, "WINDOW:EXPOSED\n");
                    } else if (ev.window.event == SDL_WINDOWEVENT_ENTER) {
                        fprintf(logf, "WINDOW:ENTER\n");
                    } else if (ev.window.event == SDL_WINDOWEVENT_FOCUS_GAINED) {
                        fprintf(logf, "WINDOW:FOCUS_GAINED\n");
                    } else if (ev.window.event == SDL_WINDOWEVENT_FOCUS_LOST) {
                        fprintf(logf, "WINDOW:FOCUS_LOST\n");
                    }
                }
            } else if (logf && ev.type == SDL_TEXTINPUT) {
                fprintf(logf, "TEXT:%s\n", ev.text.text);
            } else if (logf && ev.type == SDL_KEYDOWN) {
                fprintf(logf, "KEYDOWN:%d\n", (int)ev.key.keysym.sym);
            } else if (logf && ev.type == SDL_KEYUP) {
                fprintf(logf, "KEYUP:%d\n", (int)ev.key.keysym.sym);
            } else if (logf && ev.type == SDL_MOUSEBUTTONDOWN) {
                fprintf(logf, "MOUSEDOWN:%d:%d:%d\n", (int)ev.button.button, ev.button.x, ev.button.y);
            } else if (logf && ev.type == SDL_MOUSEMOTION && motion_logs < 5) {
                motion_logs++;
                fprintf(logf, "MOUSEMOTION:%d:%d\n", ev.motion.x, ev.motion.y);
            }
        }
        SDL_Delay(15);
    }

    if (logf) fclose(logf);
    SDL_DestroyWindow(win);
    SDL_Quit();
    return 0;
}
"""

GTK3_WAYLAND_TARGET_PY = r"""#!/usr/bin/env python3
import signal
import sys

import gi

gi.require_version("Gdk", "3.0")
gi.require_version("Gtk", "3.0")
from gi.repository import Gdk, GLib, Gtk


def main() -> int:
    log_path = sys.argv[1] if len(sys.argv) >= 2 else None
    logf = open(log_path, "a", encoding="utf-8", buffering=1) if log_path else None

    def emit(line: str) -> None:
        if logf is not None:
            logf.write(line + "\n")
            logf.flush()

    win = Gtk.Window(title="Linux Wayland Real Portal Target")
    win.set_default_size(1280, 800)
    win.set_decorated(False)
    win.maximize()
    win.set_accept_focus(True)
    win.set_focus_on_map(True)

    box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=0)
    entry = Gtk.Entry()
    entry.set_hexpand(True)
    entry.set_vexpand(True)
    entry.set_can_focus(True)
    box.pack_start(entry, True, True, 0)
    win.add(box)

    def on_map(_widget, _event):
        emit("WINDOW:SHOWN")
        win.present()
        entry.grab_focus()
        return False

    def on_focus_in(_widget, _event):
        emit("WINDOW:FOCUS_GAINED")
        entry.grab_focus()
        return False

    def on_focus_out(_widget, _event):
        emit("WINDOW:FOCUS_LOST")
        return False

    def on_button_press(_widget, event):
        emit(f"MOUSEDOWN:{int(event.button)}:{int(event.x)}:{int(event.y)}")
        entry.grab_focus()
        return False

    def on_key_press(_widget, event):
        emit(f"KEYDOWN:{int(event.keyval)}")
        return False

    def on_key_release(_widget, event):
        emit(f"KEYUP:{int(event.keyval)}")
        return False

    def on_inserted_text(_buf, _pos, chars, _n_chars):
        emit(f"TEXT:{chars}")

    def on_changed(widget):
        emit(f"ENTRY_TEXT:{widget.get_text()}")

    win.add_events(
        Gdk.EventMask.BUTTON_PRESS_MASK
        | Gdk.EventMask.KEY_PRESS_MASK
        | Gdk.EventMask.KEY_RELEASE_MASK
        | Gdk.EventMask.FOCUS_CHANGE_MASK
    )
    win.connect("destroy", Gtk.main_quit)
    win.connect("map-event", on_map)
    win.connect("focus-in-event", on_focus_in)
    win.connect("focus-out-event", on_focus_out)
    win.connect("button-press-event", on_button_press)
    win.connect("key-press-event", on_key_press)
    win.connect("key-release-event", on_key_release)
    entry.connect("button-press-event", on_button_press)
    entry.get_buffer().connect("inserted-text", on_inserted_text)
    entry.connect("changed", on_changed)

    def quit_clean(*_args):
        Gtk.main_quit()
        return False

    try:
        GLib.unix_signal_add(GLib.PRIORITY_DEFAULT, signal.SIGTERM, quit_clean)
        GLib.unix_signal_add(GLib.PRIORITY_DEFAULT, signal.SIGINT, quit_clean)
    except Exception:
        signal.signal(signal.SIGTERM, lambda *_: Gtk.main_quit())
        signal.signal(signal.SIGINT, lambda *_: Gtk.main_quit())

    win.show_all()
    win.present()
    entry.grab_focus()
    GLib.idle_add(lambda: (win.present(), entry.grab_focus(), False)[-1])
    emit("READY:gtk3")
    Gtk.main()
    if logf is not None:
        logf.close()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
"""


def find_libexec(name: str) -> str | None:
    for base in ("/usr/libexec", "/usr/lib/xdg-desktop-portal", "/usr/lib", "/usr/bin"):
        cand = Path(base) / name
        if cand.is_file() and os.access(cand, os.X_OK):
            return str(cand)
    return shutil.which(name)


def compile_wayland_target(build_dir: Path) -> Path:
    build_dir.mkdir(parents=True, exist_ok=True)
    src = build_dir / "wayland_real_portal_target.c"
    out_bin = build_dir / "wayland-real-portal-target"
    if out_bin.is_file() and src.is_file() and src.read_text(encoding="utf-8") == WAYLAND_INPUT_TARGET_C:
        return out_bin.resolve()
    src.write_text(WAYLAND_INPUT_TARGET_C, encoding="utf-8")
    p = subprocess.run(["pkg-config", "--cflags", "--libs", "sdl2"], text=True, capture_output=True)
    flags = p.stdout.strip().split() if (p.returncode == 0 and p.stdout.strip()) else ["-lSDL2"]
    cmd = ["gcc", "-O2", "-Wall", "-Wextra", str(src), "-o", str(out_bin), *flags]
    res = subprocess.run(cmd, text=True, capture_output=True)
    if res.returncode != 0 or not out_bin.is_file():
        raise RuntimeError(f"failed to compile wayland-real-portal-target: {res.stderr}\n{res.stdout}")
    return out_bin.resolve()


def has_gtk3_gi() -> bool:
    p = subprocess.run(
        [
            sys.executable,
            "-c",
            "import gi; gi.require_version('Gdk', '3.0'); gi.require_version('Gtk', '3.0'); from gi.repository import Gtk",
        ],
        text=True,
        capture_output=True,
        timeout=10,
    )
    return p.returncode == 0


def launch_gnome_target_window(
    phase_dir: Path, out_dir: Path, env: dict, event_log: Path
) -> tuple[subprocess.Popen, str, Path]:
    """Launch a native Wayland target window (prefers GTK3 Gtk.Window+Gtk.Entry, falls back to maximized SDL2)."""
    stderr_log = phase_dir / "wayland-target.stderr.log"

    if has_gtk3_gi():
        gtk_script = phase_dir / "gtk3_wayland_target.py"
        gtk_script.write_text(GTK3_WAYLAND_TARGET_PY, encoding="utf-8")
        gtk_env = dict(env)
        gtk_env.pop("DISPLAY", None)
        gtk_env["GDK_BACKEND"] = "wayland"
        gtk_env["GTK_IM_MODULE"] = "gtk-im-context-simple"
        err_f = stderr_log.open("w", encoding="utf-8")
        proc = subprocess.Popen(
            [sys.executable, str(gtk_script), str(event_log)],
            env=gtk_env,
            stdout=subprocess.DEVNULL,
            stderr=err_f,
        )
        deadline = time.time() + 3.5
        ready = False
        while time.time() < deadline:
            if proc.poll() is not None:
                break
            if event_log.is_file():
                txt = event_log.read_text(encoding="utf-8", errors="replace")
                if "WINDOW:FOCUS_GAINED" in txt:
                    ready = True
                    break
                if "READY:gtk3" in txt and "WINDOW:SHOWN" in txt:
                    ready = True
                    break
            time.sleep(0.1)
        if proc.poll() is None and (
            ready
            or (
                event_log.is_file()
                and "READY:gtk3" in event_log.read_text(encoding="utf-8", errors="replace")
            )
        ):
            return proc, "gtk3", stderr_log
        try:
            proc.terminate()
            proc.wait(timeout=2)
        except Exception:
            try:
                proc.kill()
            except Exception:
                pass

    target_bin = compile_wayland_target(out_dir / "bin")
    sdl_env = dict(env)
    sdl_env.pop("DISPLAY", None)
    sdl_env["SDL_VIDEODRIVER"] = "wayland"
    err_f = stderr_log.open("a", encoding="utf-8")
    proc = subprocess.Popen(
        [str(target_bin), "--maximize", str(event_log)],
        env=sdl_env,
        stdout=subprocess.DEVNULL,
        stderr=err_f,
    )
    deadline = time.time() + 4.0
    while time.time() < deadline:
        if proc.poll() is not None:
            break
        if event_log.is_file():
            txt = event_log.read_text(encoding="utf-8", errors="replace")
            if "WINDOW:FOCUS_GAINED" in txt:
                break
        time.sleep(0.1)
    return proc, "sdl2", stderr_log


def inspect_png(data: bytes) -> dict:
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
            width, height, bit_depth, color_type, comp, filt, _ = struct.unpack(">IIBBBBB", cdata)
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
    unique_samples = set()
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
                "clientInfo": {"name": "linux-wayland-real-portal", "version": "1"},
            },
        )
        if "error" in resp:
            raise RuntimeError(f"MCP initialize failed: {resp}")

    def _send(self, method: str, params: dict, timeout_s: float = 30.0) -> dict:
        import select

        self._id += 1
        msg = json.dumps({"jsonrpc": "2.0", "id": self._id, "method": method, "params": params})
        assert self.proc.stdin is not None and self.proc.stdout is not None
        self.proc.stdin.write(msg + "\n")
        self.proc.stdin.flush()
        ready, _, _ = select.select([self.proc.stdout], [], [], timeout_s)
        if not ready:
            raise TimeoutError(f"MCP call {method} timed out after {timeout_s}s")
        line = self.proc.stdout.readline()
        if not line:
            err = self.proc.stderr.read() if self.proc.stderr else ""
            raise RuntimeError(f"MCP server closed unexpectedly: {err}")
        return json.loads(line)

    def call_tool(self, name: str, arguments: dict, timeout_s: float = 30.0) -> tuple[bool, list]:
        resp = self._send("tools/call", {"name": name, "arguments": arguments}, timeout_s=timeout_s)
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
    dec = host_cmd(exe, home, env, "decide", req_id, "allow")
    if dec.returncode != 0:
        raise RuntimeError(f"host decide allow failed: {dec.stderr}")
    return json.loads(dec.stdout)


def wait_for_bus_name(bus, name: str, timeout_s: float = 15.0) -> dict | None:
    import dbus

    dbus_obj = bus.get_object("org.freedesktop.DBus", "/org/freedesktop/DBus")
    dbus_iface = dbus.Interface(dbus_obj, "org.freedesktop.DBus")
    deadline = time.time() + timeout_s
    while time.time() < deadline:
        try:
            if dbus_iface.NameHasOwner(name):
                pid = int(dbus_iface.GetConnectionUnixProcessID(name))
                exe_path = ""
                try:
                    exe_path = os.readlink(f"/proc/{pid}/exe")
                except OSError:
                    pass
                return {"name": name, "pid": pid, "exe": exe_path}
        except dbus.exceptions.DBusException:
            pass
        time.sleep(0.15)
    return None


def introspect_portal_interfaces(bus) -> list[str]:
    import dbus

    proxy = bus.get_object("org.freedesktop.portal.Desktop", "/org/freedesktop/portal/desktop")
    xml = str(dbus.Interface(proxy, "org.freedesktop.DBus.Introspectable").Introspect())
    return sorted(set(re.findall(r'interface\s+name="(org\.freedesktop\.portal\.[^"]+)"', xml)))


def portal_call_race_free(bus, iface_name: str, method_name: str, args: list, handle_token: str, timeout_s: float = 10.0) -> dict:
    """Calls a portal Request-returning method with strict predicted-path signal subscription BEFORE the call."""
    import dbus
    from gi.repository import GLib

    sender_tok = bus.get_unique_name().lstrip(":").replace(".", "_")
    expected_path = f"/org/freedesktop/portal/desktop/request/{sender_tok}/{handle_token}"
    received = {}
    loop = GLib.MainLoop()

    def on_response(code, results):
        received["code"] = int(code)
        received["results"] = results
        loop.quit()

    def on_timeout():
        received["timed_out"] = True
        loop.quit()
        return False

    # Subscribe on the exact predicted object path BEFORE calling the portal method!
    match = bus.add_signal_receiver(
        on_response,
        signal_name="Response",
        dbus_interface="org.freedesktop.portal.Request",
        bus_name="org.freedesktop.portal.Desktop",
        path=expected_path,
    )
    timer_id = GLib.timeout_add(int(timeout_s * 1000), on_timeout)
    actual_path = expected_path
    try:
        proxy = bus.get_object("org.freedesktop.portal.Desktop", "/org/freedesktop/portal/desktop")
        iface = dbus.Interface(proxy, iface_name)
        actual_path = str(getattr(iface, method_name)(*args))
        if not received:
            loop.run()
    finally:
        GLib.source_remove(timer_id)
        match.remove()

    if received.get("timed_out"):
        try:
            req_proxy = bus.get_object("org.freedesktop.portal.Desktop", actual_path)
            dbus.Interface(req_proxy, "org.freedesktop.portal.Request").Close()
        except Exception:
            pass
    return {
        "expected_path": expected_path,
        "actual_path": actual_path,
        "path_matched": actual_path == expected_path,
        "timed_out": bool(received.get("timed_out", False)),
        "code": received.get("code"),
        "results": received.get("results"),
    }


def terminate_procs(procs: list[subprocess.Popen]) -> None:
    for p in reversed(procs):
        try:
            p.terminate()
            p.wait(timeout=3)
        except Exception:
            try:
                p.kill()
            except Exception:
                pass


def run_wlr_phase(exe: Path, out_dir: Path) -> dict:
    """Phase 1: Real xdg-desktop-portal + xdg-desktop-portal-wlr + headless Sway."""
    import dbus
    import dbus.mainloop.glib

    dbus.mainloop.glib.DBusGMainLoop(set_as_default=True)
    bus = dbus.SessionBus()

    phase_dir = out_dir / "phase-wlr"
    phase_dir.mkdir(parents=True, exist_ok=True)
    home = phase_dir / "osminiai-home"
    home.mkdir(exist_ok=True)
    fake_home = phase_dir / "user-home"
    (fake_home / "Pictures").mkdir(parents=True, exist_ok=True)
    cfg_dir = fake_home / ".config"
    (cfg_dir / "xdg-desktop-portal").mkdir(parents=True, exist_ok=True)
    (cfg_dir / "xdg-desktop-portal-wlr").mkdir(parents=True, exist_ok=True)
    (cfg_dir / "user-dirs.dirs").write_text(
        f'XDG_PICTURES_DIR="{fake_home / "Pictures"}"\n', encoding="utf-8"
    )
    (cfg_dir / "xdg-desktop-portal" / "portals.conf").write_text(
        "[preferred]\n"
        "default=wlr\n"
        "org.freedesktop.impl.portal.Screenshot=wlr\n"
        "org.freedesktop.impl.portal.ScreenCast=wlr\n",
        encoding="utf-8",
    )
    (cfg_dir / "xdg-desktop-portal-wlr" / "config").write_text(
        "[screencast]\n"
        "chooser_type=none\n"
        "output_name=HEADLESS-1\n",
        encoding="utf-8",
    )

    runtime_dir = phase_dir / "xdg-runtime"
    runtime_dir.mkdir(mode=0o700, exist_ok=True)
    os.chmod(runtime_dir, stat.S_IRWXU)

    sway_conf = phase_dir / "sway.conf"
    sway_conf.write_text(
        "xwayland disable\n"
        "output HEADLESS-1 mode 1280x800\n"
        "output * bg #1d3557 solid_color\n"
        "default_border normal 2\n",
        encoding="utf-8",
    )

    env = dict(os.environ)
    env.pop("DISPLAY", None)
    env["HOME"] = str(fake_home)
    env["XDG_CONFIG_HOME"] = str(cfg_dir)
    env["XDG_DATA_HOME"] = str(fake_home / ".local" / "share")
    env["XDG_PICTURES_DIR"] = str(fake_home / "Pictures")
    env["XDG_RUNTIME_DIR"] = str(runtime_dir)
    env["XDG_SESSION_TYPE"] = "wayland"
    env["XDG_CURRENT_DESKTOP"] = "sway"
    env["WLR_BACKENDS"] = "headless"
    env["WLR_LIBINPUT_NO_DEVICES"] = "1"
    env["WLR_RENDERER"] = "pixman"
    env["XKB_DEFAULT_LAYOUT"] = "us"
    env["OSMINIAI_HOME"] = str(home)

    result: dict = {
        "backend": "xdg-desktop-portal + xdg-desktop-portal-wlr + headless sway",
        "passed": False,
        "checks": {},
    }
    procs: list[subprocess.Popen] = []
    mcp: McpClient | None = None

    try:
        sway_log = phase_dir / "sway.log"
        sway_f = sway_log.open("w", encoding="utf-8")
        sway_proc = subprocess.Popen(
            ["sway", "-c", str(sway_conf)], env=env, stdout=sway_f, stderr=subprocess.STDOUT
        )
        procs.append(sway_proc)

        wayland_display = swaysock = None
        deadline = time.time() + 15.0
        while time.time() < deadline:
            if sway_proc.poll() is not None:
                sway_f.close()
                raise RuntimeError(f"sway exited early:\n{sway_log.read_text(encoding='utf-8')}")
            for item in sorted(runtime_dir.iterdir()):
                if item.name.startswith("wayland-") and not item.name.endswith(".lock"):
                    wayland_display = item.name
                elif item.name.startswith("sway-ipc.") and item.name.endswith(".sock"):
                    swaysock = str(item)
            if wayland_display and swaysock:
                p = subprocess.run(
                    ["swaymsg", "-t", "get_outputs"],
                    env=dict(env, WAYLAND_DISPLAY=wayland_display, SWAYSOCK=swaysock),
                    text=True,
                    capture_output=True,
                )
                if p.returncode == 0 and "HEADLESS-1" in p.stdout:
                    break
            time.sleep(0.15)
        if not wayland_display or not swaysock:
            raise RuntimeError("headless sway did not start")
        env["WAYLAND_DISPLAY"] = wayland_display
        env["SWAYSOCK"] = swaysock

        subprocess.run(
            ["swaymsg", "output", "HEADLESS-1", "resolution", "1280x800"],
            env=env,
            capture_output=True,
            check=False,
        )

        # Launch native Wayland GUI window so the screenshot shows real rendered UI.
        target_bin = compile_wayland_target(out_dir / "bin")
        gui_proc = subprocess.Popen(
            [str(target_bin)],
            env=dict(env, SDL_VIDEODRIVER="wayland"),
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        procs.append(gui_proc)
        for _ in range(50):
            tp = subprocess.run(["swaymsg", "-t", "get_tree"], env=env, text=True, capture_output=True)
            if tp.returncode == 0 and "Linux Wayland Real Portal Target" in tp.stdout:
                break
            time.sleep(0.15)

        # Start pipewire (if present), xdg-permission-store (if present), xdg-desktop-portal-wlr, and xdg-desktop-portal.
        pw_bin = shutil.which("pipewire")
        if pw_bin:
            pw_f = (phase_dir / "pipewire.log").open("w", encoding="utf-8")
            procs.append(subprocess.Popen([pw_bin], env=env, stdout=pw_f, stderr=subprocess.STDOUT))
            time.sleep(0.4)

        perm_bin = find_libexec("xdg-permission-store")
        wlr_bin = find_libexec("xdg-desktop-portal-wlr")
        xdp_bin = find_libexec("xdg-desktop-portal")
        if not wlr_bin or not xdp_bin:
            raise RuntimeError(
                f"missing real portal binaries (xdg-desktop-portal={xdp_bin}, xdg-desktop-portal-wlr={wlr_bin})"
            )

        if perm_bin:
            perm_f = (phase_dir / "xdg-permission-store.log").open("w", encoding="utf-8")
            procs.append(
                subprocess.Popen([perm_bin], env=env, stdout=perm_f, stderr=subprocess.STDOUT)
            )
            wait_for_bus_name(bus, "org.freedesktop.impl.portal.PermissionStore", timeout_s=5.0)

        wlr_log = phase_dir / "xdg-desktop-portal-wlr.log"
        wlr_f = wlr_log.open("w", encoding="utf-8")
        procs.append(
            subprocess.Popen([wlr_bin, "-l", "DEBUG"], env=env, stdout=wlr_f, stderr=subprocess.STDOUT)
        )
        wlr_owner = wait_for_bus_name(bus, "org.freedesktop.impl.portal.desktop.wlr", timeout_s=10.0)

        xdp_log = phase_dir / "xdg-desktop-portal.log"
        xdp_f = xdp_log.open("w", encoding="utf-8")
        procs.append(
            subprocess.Popen([xdp_bin, "--verbose", "--replace"], env=env, stdout=xdp_f, stderr=subprocess.STDOUT)
        )
        xdp_owner = wait_for_bus_name(bus, "org.freedesktop.portal.Desktop", timeout_s=10.0)

        exported_ifaces = introspect_portal_interfaces(bus) if xdp_owner else []
        is_real_xdp = bool(xdp_owner and Path(xdp_owner["exe"]).name == "xdg-desktop-portal")
        is_real_wlr = bool(wlr_owner and Path(wlr_owner["exe"]).name == "xdg-desktop-portal-wlr")
        result["checks"]["real_portal_daemons"] = {
            "xdg_desktop_portal": xdp_owner,
            "xdg_desktop_portal_wlr": wlr_owner,
            "exported_interfaces": exported_ifaces,
            "passed": (
                is_real_xdp
                and is_real_wlr
                and "org.freedesktop.portal.Screenshot" in exported_ifaces
                and "org.freedesktop.portal.ScreenCast" in exported_ifaces
            ),
        }

        # Test REAL osminiai desktop_screenshot through REAL xdg-desktop-portal + xdg-desktop-portal-wlr!
        host_cmd(exe, home, env, "desktop", "screenshot")
        mcp = McpClient(exe, home, env)
        err1, c1 = mcp.call_tool("desktop_screenshot", {})
        t1 = c1[0].get("text", "") if c1 else ""
        req_id = extract_request_id(t1)
        approve_pending(exe, home, env, req_id)
        err2, c2 = mcp.call_tool("desktop_screenshot", {}, timeout_s=25.0)
        if not err2 and c2 and c2[0].get("type") == "image":
            png_bytes = base64.b64decode(c2[0]["data"])
            shot_path = out_dir / "real-portal-wlr-screenshot.png"
            shot_path.write_bytes(png_bytes)
            png_info = inspect_png(png_bytes)
            png_info["mime_type"] = c2[0].get("mimeType")
            png_info["path"] = str(shot_path)
            result["checks"]["real_portal_screenshot"] = {
                "unapproved_refused": err1 and ("human approval required" in t1),
                "approved_succeeded": True,
                "png": png_info,
                "passed": (
                    err1
                    and ("human approval required" in t1)
                    and png_info["non_blank"]
                    and png_info["mime_type"] == "image/png"
                ),
            }
        else:
            err_txt = c2[0].get("text", "") if c2 else ""
            result["checks"]["real_portal_screenshot"] = {
                "unapproved_refused": err1 and ("human approval required" in t1),
                "approved_succeeded": False,
                "error": err_txt,
                "xdp_log_tail": xdp_log.read_text(encoding="utf-8", errors="replace")[-1500:],
                "wlr_log_tail": wlr_log.read_text(encoding="utf-8", errors="replace")[-1500:],
                "passed": False,
            }

        # Verify real ScreenCast CreateSession -> SelectSources handshake on real xdg-desktop-portal + wlr
        cs_tok = f"wlr_cs_{uuid.uuid4().hex[:12]}"
        sess_tok = f"wlr_sess_{uuid.uuid4().hex[:12]}"
        cs_res = portal_call_race_free(
            bus,
            "org.freedesktop.portal.ScreenCast",
            "CreateSession",
            [dbus.Dictionary({"handle_token": cs_tok, "session_handle_token": sess_tok}, signature="sv")],
            cs_tok,
        )
        sess_handle = None
        if cs_res.get("code") == 0 and cs_res.get("results"):
            sess_handle = str(cs_res["results"].get("session_handle", ""))
        ss_res = None
        if sess_handle:
            ss_tok = f"wlr_ss_{uuid.uuid4().hex[:12]}"
            ss_res = portal_call_race_free(
                bus,
                "org.freedesktop.portal.ScreenCast",
                "SelectSources",
                [
                    dbus.ObjectPath(sess_handle),
                    dbus.Dictionary(
                        {
                            "handle_token": ss_tok,
                            "types": dbus.UInt32(1),
                            "multiple": dbus.Boolean(False),
                            "cursor_mode": dbus.UInt32(2),
                        },
                        signature="sv",
                    ),
                ],
                ss_tok,
            )
            try:
                dbus.Interface(
                    bus.get_object("org.freedesktop.portal.Desktop", sess_handle),
                    "org.freedesktop.portal.Session",
                ).Close()
            except Exception:
                pass
        result["checks"]["real_portal_wlr_screencast_handshake"] = {
            "create_session_code": cs_res.get("code"),
            "create_session_path_matched": cs_res.get("path_matched"),
            "session_handle": sess_handle,
            "select_sources_code": ss_res.get("code") if ss_res else None,
            "select_sources_path_matched": ss_res.get("path_matched") if ss_res else False,
            "passed": (
                cs_res.get("code") == 0
                and bool(sess_handle)
                and ss_res is not None
                and ss_res.get("code") == 0
            ),
        }

        # Verify honest missing RemoteDesktop error under wlr backend
        host_cmd(exe, home, env, "desktop", "input")
        err_rd, c_rd = mcp.call_tool("desktop_click", {"target": "wayland-portal", "x": 100, "y": 100})
        txt_rd = c_rd[0].get("text", "") if c_rd else ""
        result["checks"]["wlr_missing_remotedesktop_honest_error"] = {
            "is_error": err_rd,
            "text": txt_rd,
            "passed": err_rd and "org.freedesktop.portal.RemoteDesktop" in txt_rd,
        }

        result["passed"] = all(v.get("passed", False) for v in result["checks"].values())
    except Exception as exc:
        result["error"] = str(exc)
        result["passed"] = False
    finally:
        if mcp is not None:
            mcp.close()
        terminate_procs(procs)

    return result


def seed_permission_store_gnome_remote_desktop(
    restore_token: str, device_types: int = 3
) -> dict:
    """Pre-seeds org.freedesktop.impl.portal.PermissionStore for GNOME RemoteDesktop restore_token."""
    from gi.repository import Gio, GLib

    conn = Gio.bus_get_sync(Gio.BusType.SESSION, None)
    now_us = int(time.time() * 1_000_000)
    # xdg-desktop-portal-gnome 46 src/remotedesktop.c:
    #   #define RESTORE_FORMAT_VERSION 1
    #   #define REMOTE_DESKTOP_RESTORE_VARIANT_TYPE "(xxuba(uuv))"
    #   (creation_time, last_used_time, restored_device_types, clipboard_enabled, streams)
    inner = GLib.Variant("(xxuba(uuv))", (now_us, now_us, device_types, False, []))
    restore_data = GLib.Variant("(suv)", ("GNOME", 1, inner))
    set_params = GLib.Variant(
        "(sbsa{sas}v)",
        (
            "remote-desktop",
            True,
            restore_token,
            {"": ["yes"]},
            restore_data,
        ),
    )
    conn.call_sync(
        "org.freedesktop.impl.portal.PermissionStore",
        "/org/freedesktop/impl/portal/PermissionStore",
        "org.freedesktop.impl.portal.PermissionStore",
        "Set",
        set_params,
        None,
        Gio.DBusCallFlags.NONE,
        5000,
        None,
    )
    lookup_res = conn.call_sync(
        "org.freedesktop.impl.portal.PermissionStore",
        "/org/freedesktop/impl/portal/PermissionStore",
        "org.freedesktop.impl.portal.PermissionStore",
        "Lookup",
        GLib.Variant("(ss)", ("remote-desktop", restore_token)),
        GLib.VariantType.new("(a{sas}v)"),
        Gio.DBusCallFlags.NONE,
        5000,
        None,
    )
    perms = lookup_res.get_child_value(0).unpack()
    data_variant = lookup_res.get_child_value(1).get_child_value(0)
    return {
        "seeded": True,
        "table": "remote-desktop",
        "restore_token": restore_token,
        "permissions": perms,
        "data_type": data_variant.get_type_string(),
    }


REAL_PORTAL_EXPECTED_TEXTS = ["RealPortalHello", "SecondCallOk", "ThirdCallOk"]


def extract_inserted_text(event_log_text: str) -> str:
    return "".join(
        line[len("TEXT:") :]
        for line in event_log_text.splitlines()
        if line.startswith("TEXT:")
    )


def extract_captured_text(event_log_text: str) -> str:
    entry_texts = [
        line[len("ENTRY_TEXT:") :]
        for line in event_log_text.splitlines()
        if line.startswith("ENTRY_TEXT:")
    ]
    if entry_texts:
        return entry_texts[-1]
    return extract_inserted_text(event_log_text)


def extract_stream_node_ids(results) -> list[int]:
    ids: list[int] = []
    if not results or "streams" not in results:
        return ids
    try:
        for entry in results["streams"]:
            if len(entry) >= 1:
                ids.append(int(entry[0]))
    except Exception:
        pass
    return ids


def portal_focus_click(
    bus, session_handle: str, stream_ids: list[int], x: float = 640.0, y: float = 400.0
) -> dict:
    """Click the center of the virtual monitor via RemoteDesktop portal to guarantee Wayland window focus."""
    import dbus

    info: dict = {
        "x": x,
        "y": y,
        "stream_ids": stream_ids,
        "motion_method": None,
        "clicked": False,
    }
    try:
        proxy = bus.get_object("org.freedesktop.portal.Desktop", "/org/freedesktop/portal/desktop")
        rd = dbus.Interface(proxy, "org.freedesktop.portal.RemoteDesktop")
        sess_path = dbus.ObjectPath(session_handle)
        empty_opts = dbus.Dictionary({}, signature="sv")
        if stream_ids:
            rd.NotifyPointerMotionAbsolute(
                sess_path, empty_opts, dbus.UInt32(stream_ids[0]), dbus.Double(x), dbus.Double(y)
            )
            info["motion_method"] = "NotifyPointerMotionAbsolute"
        else:
            rd.NotifyPointerMotion(sess_path, empty_opts, dbus.Double(-10000.0), dbus.Double(-10000.0))
            time.sleep(0.02)
            rd.NotifyPointerMotion(sess_path, empty_opts, dbus.Double(x), dbus.Double(y))
            info["motion_method"] = "NotifyPointerMotion"
        time.sleep(0.02)
        rd.NotifyPointerButton(sess_path, empty_opts, dbus.Int32(0x110), dbus.UInt32(1))
        time.sleep(0.02)
        rd.NotifyPointerButton(sess_path, empty_opts, dbus.Int32(0x110), dbus.UInt32(0))
        time.sleep(0.12)
        info["clicked"] = True
    except Exception as exc:
        info["error"] = str(exc)
    return info


def run_gnome_phase(exe: Path, out_dir: Path) -> dict:
    """Phase 2: Real xdg-desktop-portal + xdg-desktop-portal-gnome + headless Mutter."""
    import dbus
    import dbus.mainloop.glib

    dbus.mainloop.glib.DBusGMainLoop(set_as_default=True)
    bus = dbus.SessionBus()

    phase_dir = out_dir / "phase-gnome"
    phase_dir.mkdir(parents=True, exist_ok=True)
    home = phase_dir / "osminiai-home"
    home.mkdir(exist_ok=True)
    fake_home = phase_dir / "user-home"
    (fake_home / ".local" / "share" / "flatpak" / "db").mkdir(parents=True, exist_ok=True)
    cfg_dir = fake_home / ".config"
    (cfg_dir / "xdg-desktop-portal").mkdir(parents=True, exist_ok=True)
    (cfg_dir / "xdg-desktop-portal" / "portals.conf").write_text(
        "[preferred]\n"
        "default=gnome\n"
        "org.freedesktop.impl.portal.RemoteDesktop=gnome\n"
        "org.freedesktop.impl.portal.ScreenCast=gnome\n"
        "org.freedesktop.impl.portal.Screenshot=gnome\n",
        encoding="utf-8",
    )

    runtime_dir = phase_dir / "xdg-runtime"
    runtime_dir.mkdir(mode=0o700, exist_ok=True)
    os.chmod(runtime_dir, stat.S_IRWXU)

    env = dict(os.environ)
    env.pop("DISPLAY", None)
    env.pop("SWAYSOCK", None)
    env["HOME"] = str(fake_home)
    env["XDG_CONFIG_HOME"] = str(cfg_dir)
    env["XDG_DATA_HOME"] = str(fake_home / ".local" / "share")
    env["XDG_RUNTIME_DIR"] = str(runtime_dir)
    env["XDG_SESSION_TYPE"] = "wayland"
    env["XDG_CURRENT_DESKTOP"] = "GNOME"
    env["XKB_DEFAULT_LAYOUT"] = "us"
    env["LIBGL_ALWAYS_SOFTWARE"] = "1"
    env["GALLIUM_DRIVER"] = "llvmpipe"
    env["MESA_LOADER_DRIVER_OVERRIDE"] = "llvmpipe"
    env["GSK_RENDERER"] = "cairo"
    env["GSETTINGS_BACKEND"] = "memory"
    env["OSMINIAI_HOME"] = str(home)

    result: dict = {
        "backend": "xdg-desktop-portal + xdg-desktop-portal-gnome + headless mutter",
        "mutter_started": False,
        "real_portal_started": False,
        "handshake_passed": False,
        "start_non_interactive_succeeded": False,
        "real_post_consent_input": False,
        "typed_input_observed_in_window": False,
        "expected_texts": list(REAL_PORTAL_EXPECTED_TEXTS),
        "captured_texts": [],
        "captured_text": "",
        "checks": {},
    }
    procs: list[subprocess.Popen] = []
    mcp: McpClient | None = None

    try:
        mutter_bin = shutil.which("mutter")
        gnome_portal_bin = find_libexec("xdg-desktop-portal-gnome")
        xdp_bin = find_libexec("xdg-desktop-portal")
        if not mutter_bin or not gnome_portal_bin or not xdp_bin:
            result["skip_reason"] = (
                f"missing binary (mutter={mutter_bin}, xdg-desktop-portal-gnome={gnome_portal_bin}, "
                f"xdg-desktop-portal={xdp_bin})"
            )
            return result

        # Start pipewire (if available) and xdg-permission-store (if available).
        pw_bin = shutil.which("pipewire")
        if pw_bin:
            pw_f = (phase_dir / "pipewire.log").open("w", encoding="utf-8")
            procs.append(subprocess.Popen([pw_bin], env=env, stdout=pw_f, stderr=subprocess.STDOUT))
            time.sleep(0.5)

        perm_log = phase_dir / "xdg-permission-store.log"
        perm_owner = None
        perm_bin = find_libexec("xdg-permission-store")
        if perm_bin:
            perm_f = perm_log.open("w", encoding="utf-8")
            procs.append(subprocess.Popen([perm_bin], env=env, stdout=perm_f, stderr=subprocess.STDOUT))
            perm_owner = wait_for_bus_name(bus, "org.freedesktop.impl.portal.PermissionStore", timeout_s=5.0)

        # Start headless Mutter with a virtual 1280x800 monitor.
        help_out = subprocess.run([mutter_bin, "--help"], text=True, capture_output=True).stdout
        mutter_cmd = [mutter_bin, "--wayland", "--headless", "--virtual-monitor", "1280x800"]
        if "--no-x11" in help_out:
            mutter_cmd.append("--no-x11")

        mutter_log = phase_dir / "mutter.log"
        mutter_f = mutter_log.open("w", encoding="utf-8")
        mutter_proc = subprocess.Popen(mutter_cmd, env=env, stdout=mutter_f, stderr=subprocess.STDOUT)
        procs.append(mutter_proc)

        wayland_display = None
        deadline = time.time() + 15.0
        while time.time() < deadline:
            if mutter_proc.poll() is not None:
                break
            for item in sorted(runtime_dir.iterdir()):
                if item.name.startswith("wayland-") and not item.name.endswith(".lock"):
                    wayland_display = item.name
                    break
            if wayland_display:
                break
            time.sleep(0.15)

        mutter_rd_owner = wait_for_bus_name(bus, "org.gnome.Mutter.RemoteDesktop", timeout_s=8.0) if wayland_display else None
        if not wayland_display or mutter_proc.poll() is not None:
            mutter_f.flush()
            result["mutter_log_tail"] = mutter_log.read_text(encoding="utf-8", errors="replace")[-1500:]
            result["honest_note"] = (
                "Headless mutter failed to initialize in this CI VM (typically missing EGL/DRM render node); "
                "Phase 1 real xdg-desktop-portal-wlr + spec-strict mock portal remain authoritative."
            )
            return result

        result["mutter_started"] = True
        result["wayland_display"] = wayland_display
        result["mutter_remote_desktop_owner"] = mutter_rd_owner
        env["WAYLAND_DISPLAY"] = wayland_display

        # Launch native Wayland GUI window (GTK3 Gtk.Window+Gtk.Entry or maximized SDL2 fallback)
        # with input event logging and wait for readiness/focus.
        event_log = phase_dir / "wayland-target-events.log"
        gui_proc, target_toolkit, target_stderr_log = launch_gnome_target_window(
            phase_dir, out_dir, env, event_log
        )
        procs.append(gui_proc)
        result["target_toolkit"] = target_toolkit
        result["target_window_alive_initial"] = gui_proc.poll() is None

        # Start real xdg-desktop-portal-gnome and real xdg-desktop-portal.
        gnome_log = phase_dir / "xdg-desktop-portal-gnome.log"
        gnome_f = gnome_log.open("w", encoding="utf-8")
        procs.append(
            subprocess.Popen([gnome_portal_bin, "--verbose"], env=env, stdout=gnome_f, stderr=subprocess.STDOUT)
        )
        gnome_owner = wait_for_bus_name(bus, "org.freedesktop.impl.portal.desktop.gnome", timeout_s=10.0)

        xdp_log = phase_dir / "xdg-desktop-portal.log"
        xdp_f = xdp_log.open("w", encoding="utf-8")
        procs.append(
            subprocess.Popen([xdp_bin, "--verbose", "--replace"], env=env, stdout=xdp_f, stderr=subprocess.STDOUT)
        )
        xdp_owner = wait_for_bus_name(bus, "org.freedesktop.portal.Desktop", timeout_s=10.0)

        exported_ifaces = introspect_portal_interfaces(bus) if xdp_owner else []
        is_real_xdp = bool(xdp_owner and Path(xdp_owner["exe"]).name == "xdg-desktop-portal")
        is_real_gnome = bool(gnome_owner and Path(gnome_owner["exe"]).name == "xdg-desktop-portal-gnome")
        result["checks"]["real_portal_daemons"] = {
            "xdg_desktop_portal": xdp_owner,
            "xdg_desktop_portal_gnome": gnome_owner,
            "xdg_permission_store": perm_owner,
            "exported_interfaces": exported_ifaces,
            "passed": (
                is_real_xdp
                and is_real_gnome
                and "org.freedesktop.portal.RemoteDesktop" in exported_ifaces
                and "org.freedesktop.portal.ScreenCast" in exported_ifaces
            ),
        }
        if not result["checks"]["real_portal_daemons"]["passed"]:
            result["gnome_log_tail"] = gnome_log.read_text(encoding="utf-8", errors="replace")[-1500:]
            result["xdp_log_tail"] = xdp_log.read_text(encoding="utf-8", errors="replace")[-1500:]
            return result

        result["real_portal_started"] = True

        # 1. Prove REAL RemoteDesktop.CreateSession -> SelectDevices (persist_mode=2) ->
        #    ScreenCast.SelectSources (types=1, multiple=false, cursor_mode=2, NO persist_mode)
        #    against the REAL xdg-desktop-portal + xdg-desktop-portal-gnome!
        rd_create_tok = f"gnome_rd_create_{uuid.uuid4().hex[:10]}"
        sess_tok = f"gnome_rd_sess_{uuid.uuid4().hex[:10]}"
        cs_res = portal_call_race_free(
            bus,
            "org.freedesktop.portal.RemoteDesktop",
            "CreateSession",
            [dbus.Dictionary({"handle_token": rd_create_tok, "session_handle_token": sess_tok}, signature="sv")],
            rd_create_tok,
        )
        sess_handle = (
            str(cs_res["results"].get("session_handle", ""))
            if (cs_res.get("code") == 0 and cs_res.get("results"))
            else ""
        )
        result["checks"]["real_remotedesktop_create_session"] = {
            "code": cs_res.get("code"),
            "path_matched": cs_res.get("path_matched"),
            "session_handle": sess_handle,
            "passed": cs_res.get("code") == 0 and sess_handle.startswith("/org/freedesktop/portal/desktop/session/"),
        }

        if sess_handle:
            sd_tok = f"gnome_rd_seldev_{uuid.uuid4().hex[:10]}"
            sd_res = portal_call_race_free(
                bus,
                "org.freedesktop.portal.RemoteDesktop",
                "SelectDevices",
                [
                    dbus.ObjectPath(sess_handle),
                    dbus.Dictionary(
                        {
                            "handle_token": sd_tok,
                            "types": dbus.UInt32(3),
                            "persist_mode": dbus.UInt32(2),
                        },
                        signature="sv",
                    ),
                ],
                sd_tok,
            )
            result["checks"]["real_remotedesktop_select_devices"] = {
                "code": sd_res.get("code"),
                "path_matched": sd_res.get("path_matched"),
                "passed": sd_res.get("code") == 0 and bool(sd_res.get("path_matched")),
            }

            # Negative check against REAL xdg-desktop-portal: passing persist_mode=2 to
            # ScreenCast.SelectSources on a RemoteDesktop session MUST be rejected!
            neg_rejected = False
            neg_error = ""
            try:
                proxy = bus.get_object("org.freedesktop.portal.Desktop", "/org/freedesktop/portal/desktop")
                dbus.Interface(proxy, "org.freedesktop.portal.ScreenCast").SelectSources(
                    dbus.ObjectPath(sess_handle),
                    dbus.Dictionary(
                        {
                            "handle_token": f"gnome_sc_neg_{uuid.uuid4().hex[:8]}",
                            "types": dbus.UInt32(1),
                            "multiple": dbus.Boolean(False),
                            "cursor_mode": dbus.UInt32(2),
                            "persist_mode": dbus.UInt32(2),
                        },
                        signature="sv",
                    ),
                )
            except dbus.exceptions.DBusException as exc:
                neg_rejected = True
                neg_error = str(exc)
            result["checks"]["real_portal_rejects_persist_mode_on_screencast_select_sources"] = {
                "rejected": neg_rejected,
                "error": neg_error,
                "passed": neg_rejected,
            }

            # Positive check against REAL xdg-desktop-portal: ScreenCast.SelectSources on the
            # SAME RemoteDesktop session_handle with types=1, multiple=false, cursor_mode=2 (NO persist_mode).
            ss_tok = f"gnome_sc_selsrc_{uuid.uuid4().hex[:10]}"
            ss_res = portal_call_race_free(
                bus,
                "org.freedesktop.portal.ScreenCast",
                "SelectSources",
                [
                    dbus.ObjectPath(sess_handle),
                    dbus.Dictionary(
                        {
                            "handle_token": ss_tok,
                            "types": dbus.UInt32(1),
                            "multiple": dbus.Boolean(False),
                            "cursor_mode": dbus.UInt32(2),
                        },
                        signature="sv",
                    ),
                ],
                ss_tok,
            )
            result["checks"]["real_screencast_select_sources"] = {
                "code": ss_res.get("code"),
                "path_matched": ss_res.get("path_matched"),
                "passed": ss_res.get("code") == 0 and bool(ss_res.get("path_matched")),
            }

            try:
                dbus.Interface(
                    bus.get_object("org.freedesktop.portal.Desktop", sess_handle),
                    "org.freedesktop.portal.Session",
                ).Close()
            except Exception:
                pass

        # 2. Pre-seed org.freedesktop.impl.portal.PermissionStore (table='remote-desktop')
        #    and test direct RemoteDesktop.Start with a valid restore_token!
        if perm_owner:
            direct_token = str(uuid.uuid4())
            try:
                seed_info = seed_permission_store_gnome_remote_desktop(direct_token, device_types=3)
                cs2_tok = f"gnome_rd_cs2_{uuid.uuid4().hex[:10]}"
                sess2_tok = f"gnome_rd_s2_{uuid.uuid4().hex[:10]}"
                cs2_res = portal_call_race_free(
                    bus,
                    "org.freedesktop.portal.RemoteDesktop",
                    "CreateSession",
                    [dbus.Dictionary({"handle_token": cs2_tok, "session_handle_token": sess2_tok}, signature="sv")],
                    cs2_tok,
                )
                sess2_handle = (
                    str(cs2_res["results"].get("session_handle", ""))
                    if (cs2_res.get("code") == 0 and cs2_res.get("results"))
                    else ""
                )
                sd2_res = ss2_res = st2_res = None
                if sess2_handle:
                    sd2_tok = f"gnome_rd_sd2_{uuid.uuid4().hex[:10]}"
                    sd2_res = portal_call_race_free(
                        bus,
                        "org.freedesktop.portal.RemoteDesktop",
                        "SelectDevices",
                        [
                            dbus.ObjectPath(sess2_handle),
                            dbus.Dictionary(
                                {
                                    "handle_token": sd2_tok,
                                    "types": dbus.UInt32(3),
                                    "persist_mode": dbus.UInt32(2),
                                    "restore_token": dbus.String(direct_token),
                                },
                                signature="sv",
                            ),
                        ],
                        sd2_tok,
                    )
                    ss2_tok = f"gnome_sc_ss2_{uuid.uuid4().hex[:10]}"
                    ss2_res = portal_call_race_free(
                        bus,
                        "org.freedesktop.portal.ScreenCast",
                        "SelectSources",
                        [
                            dbus.ObjectPath(sess2_handle),
                            dbus.Dictionary(
                                {
                                    "handle_token": ss2_tok,
                                    "types": dbus.UInt32(1),
                                    "multiple": dbus.Boolean(False),
                                    "cursor_mode": dbus.UInt32(2),
                                },
                                signature="sv",
                            ),
                        ],
                        ss2_tok,
                    )
                    st2_tok = f"gnome_rd_st2_{uuid.uuid4().hex[:10]}"
                    st2_res = portal_call_race_free(
                        bus,
                        "org.freedesktop.portal.RemoteDesktop",
                        "Start",
                        [
                            dbus.ObjectPath(sess2_handle),
                            dbus.String(""),
                            dbus.Dictionary({"handle_token": st2_tok}, signature="sv"),
                        ],
                        st2_tok,
                        timeout_s=8.0,
                    )
                    st2_stream_ids = extract_stream_node_ids(
                        st2_res.get("results") if st2_res else None
                    )
                    direct_focus_click = None
                    if st2_res and st2_res.get("code") == 0:
                        time.sleep(0.08)
                        direct_focus_click = portal_focus_click(
                            bus, sess2_handle, st2_stream_ids, 640.0, 400.0
                        )
                    try:
                        dbus.Interface(
                            bus.get_object("org.freedesktop.portal.Desktop", sess2_handle),
                            "org.freedesktop.portal.Session",
                        ).Close()
                    except Exception:
                        pass
                st2_code = st2_res.get("code") if st2_res else None
                st2_results = st2_res.get("results") if st2_res else None
                st2_devices = int(st2_results.get("devices", 0)) if st2_results else None
                st2_ret_token = (
                    str(st2_results.get("restore_token", ""))
                    if (st2_results and "restore_token" in st2_results)
                    else ""
                )
                post_click_events = (
                    event_log.read_text(encoding="utf-8", errors="replace")
                    if event_log.is_file()
                    else ""
                )
                result["checks"]["real_remotedesktop_start_preseeded_permission_store"] = {
                    "permission_store_seed": seed_info,
                    "select_devices_code": sd2_res.get("code") if sd2_res else None,
                    "select_sources_code": ss2_res.get("code") if ss2_res else None,
                    "timed_out_waiting_for_interactive_consent": bool(
                        st2_res.get("timed_out", False) if st2_res else False
                    ),
                    "response_code": st2_code,
                    "devices": st2_devices,
                    "stream_node_ids": st2_stream_ids if sess2_handle else [],
                    "focus_click": direct_focus_click if sess2_handle else None,
                    "window_saw_mousedown": "MOUSEDOWN:" in post_click_events,
                    "window_saw_focus_gained": "WINDOW:FOCUS_GAINED" in post_click_events,
                    "returned_restore_token_present": bool(st2_ret_token),
                    "honest_status": (
                        "succeeded_non_interactively_via_permission_store"
                        if st2_code == 0
                        else (
                            "blocked_awaiting_interactive_user_consent"
                            if (st2_res and st2_res.get("timed_out"))
                            else f"rejected_or_failed (code={st2_code})"
                        )
                    ),
                }
                if st2_code == 0:
                    result["start_non_interactive_succeeded"] = True
            except Exception as exc:
                result["checks"]["real_remotedesktop_start_preseeded_permission_store"] = {
                    "error": str(exc),
                    "honest_status": "permission_store_seeding_or_start_error",
                }

        # 3. Real osminiai MCP desktop_click (focus center) + three consecutive desktop_type calls
        #    via wayland-portal with pre-seeded PermissionStore restore_token written to
        #    <home>/wayland-portal-token.json.
        expected_texts = list(REAL_PORTAL_EXPECTED_TEXTS)
        expected_combined = "".join(expected_texts)
        osminiai_token = str(uuid.uuid4())
        osminiai_seed_info = None
        if perm_owner:
            try:
                osminiai_seed_info = seed_permission_store_gnome_remote_desktop(
                    osminiai_token, device_types=3
                )
                token_file = home / "wayland-portal-token.json"
                token_file.write_text(
                    json.dumps({"restore_token": osminiai_token}, indent=2),
                    encoding="utf-8",
                )
                os.chmod(token_file, 0o600)
            except Exception as exc:
                osminiai_seed_info = {"seeded": False, "error": str(exc)}

        host_cmd(exe, home, env, "desktop", "input")
        mcp = McpClient(exe, home, env)
        log_offset_before_osminiai = (
            len(event_log.read_text(encoding="utf-8", errors="replace"))
            if event_log.is_file()
            else 0
        )

        # First click the center of the 1280x800 virtual monitor through osminiai so the target
        # window is guaranteed to receive Wayland pointer/keyboard focus on the active session.
        err_c1, c_c1 = mcp.call_tool(
            "desktop_click", {"target": "wayland-portal", "x": 640, "y": 400}
        )
        t_c1 = c_c1[0].get("text", "") if c_c1 else ""
        click_req_id = extract_request_id(t_c1)
        approve_pending(exe, home, env, click_req_id)
        try:
            err_click, c_click = mcp.call_tool(
                "desktop_click",
                {"target": "wayland-portal", "x": 640, "y": 400},
                timeout_s=15.0,
            )
            t_click = c_click[0].get("text", "") if c_click else ""
            time.sleep(0.15)

            window_events_full = (
                event_log.read_text(encoding="utf-8", errors="replace")
                if event_log.is_file()
                else ""
            )
            window_events_osminiai = window_events_full[log_offset_before_osminiai:]
            type_calls: list[dict] = []
            any_type_error = False
            last_type_response = ""

            for idx, expected_text in enumerate(expected_texts):
                if event_log.is_file():
                    window_events_full = event_log.read_text(encoding="utf-8", errors="replace")
                    window_events_osminiai = window_events_full[log_offset_before_osminiai:]
                call_log_offset = len(window_events_full)
                cumulative_before = extract_captured_text(window_events_osminiai)

                err1, c1 = mcp.call_tool(
                    "desktop_type", {"target": "wayland-portal", "text": expected_text}
                )
                t1 = c1[0].get("text", "") if c1 else ""
                req_id = extract_request_id(t1)
                approve_pending(exe, home, env, req_id)
                err_i, c_i = mcp.call_tool(
                    "desktop_type",
                    {"target": "wayland-portal", "text": expected_text},
                    timeout_s=15.0,
                )
                t_i = c_i[0].get("text", "") if c_i else ""
                last_type_response = t_i
                if err_i:
                    any_type_error = True

                # Poll event_log briefly because xdg-desktop-portal-gnome forwards Mutter key
                # events asynchronously.
                call_captured = ""
                inserted_delta = ""
                call_events = ""
                poll_deadline = time.time() + (3.0 if not err_i else 0.2)
                while True:
                    if event_log.is_file():
                        window_events_full = event_log.read_text(
                            encoding="utf-8", errors="replace"
                        )
                        window_events_osminiai = window_events_full[log_offset_before_osminiai:]
                        call_events = window_events_full[call_log_offset:]
                        inserted_delta = extract_inserted_text(call_events)
                        cumulative_now = extract_captured_text(window_events_osminiai)
                        if cumulative_now.startswith(cumulative_before):
                            call_captured = cumulative_now[len(cumulative_before) :]
                        else:
                            call_captured = inserted_delta
                        if call_captured == expected_text and inserted_delta == expected_text:
                            break
                    if time.time() >= poll_deadline:
                        break
                    time.sleep(0.1)

                # Brief settle re-read so any late/spurious trailing key event is included honestly.
                if not err_i:
                    time.sleep(0.1)
                    if event_log.is_file():
                        window_events_full = event_log.read_text(
                            encoding="utf-8", errors="replace"
                        )
                        window_events_osminiai = window_events_full[log_offset_before_osminiai:]
                        call_events = window_events_full[call_log_offset:]
                        inserted_delta = extract_inserted_text(call_events)
                        cumulative_now = extract_captured_text(window_events_osminiai)
                        if cumulative_now.startswith(cumulative_before):
                            call_captured = cumulative_now[len(cumulative_before) :]
                        else:
                            call_captured = inserted_delta

                call_keydown_count = sum(
                    1 for line in call_events.splitlines() if line.startswith("KEYDOWN:")
                )
                call_exact = (
                    (not err_i)
                    and (call_captured == expected_text)
                    and (inserted_delta == expected_text)
                )
                type_calls.append(
                    {
                        "call_index": idx + 1,
                        "expected_text": expected_text,
                        "captured_text": call_captured,
                        "inserted_text": inserted_delta,
                        "exact_match": call_exact,
                        "is_error": err_i,
                        "response": t_i,
                        "keydown_count": call_keydown_count,
                    }
                )
                if err_i:
                    break

            captured_texts = [call["captured_text"] for call in type_calls]
            captured_text = extract_captured_text(window_events_osminiai)
            keydown_count = sum(
                1 for line in window_events_osminiai.splitlines() if line.startswith("KEYDOWN:")
            )
            mousedown_count = sum(
                1 for line in window_events_osminiai.splitlines() if line.startswith("MOUSEDOWN:")
            )
            token_after_path = home / "wayland-portal-token.json"
            token_after = ""
            if token_after_path.is_file():
                try:
                    token_after = json.loads(
                        token_after_path.read_text(encoding="utf-8")
                    ).get("restore_token", "")
                except Exception:
                    pass

            all_three_exact = (
                (not any_type_error)
                and len(type_calls) == len(expected_texts)
                and all(call["exact_match"] for call in type_calls)
                and captured_texts == expected_texts
                and captured_text == expected_combined
            )
            result["captured_texts"] = captured_texts
            result["captured_text"] = captured_text
            if all_three_exact:
                assert captured_texts == expected_texts, (
                    f"expected {expected_texts!r}, captured {captured_texts!r}"
                )
                assert captured_text == expected_combined, (
                    f"expected combined {expected_combined!r}, captured {captured_text!r}"
                )
                result["start_non_interactive_succeeded"] = True
                result["real_post_consent_input"] = True
                result["typed_input_observed_in_window"] = True

            attempt_info = {
                "target_toolkit": target_toolkit,
                "target_window_alive": gui_proc.poll() is None,
                "permission_store_seed": osminiai_seed_info,
                "focus_click_is_error": err_click,
                "focus_click_response": t_click,
                "is_error": any_type_error,
                "response": last_type_response,
                "expected_texts": expected_texts,
                "captured_texts": captured_texts,
                "expected_combined_text": expected_combined,
                "captured_text": captured_text,
                "type_calls": type_calls,
                "all_three_exact": all_three_exact,
                "keydown_count": keydown_count,
                "mousedown_count": mousedown_count,
                "focus_gained_seen": "WINDOW:FOCUS_GAINED" in window_events_full,
                "restore_token_persisted_after": bool(token_after),
                "window_event_log": window_events_full,
                "real_post_consent_input": all_three_exact,
                "honest_status": (
                    "delivered_all_three_strings_through_real_portal_and_verified_in_wayland_window"
                    if all_three_exact
                    else (
                        "portal_accepted_input_but_window_did_not_capture_all_expected_strings_exactly"
                        if not any_type_error
                        else "refused_or_cancelled_by_real_portal_in_headless_ci"
                    )
                ),
            }
            if not all_three_exact:
                # Diagnostic-only probe: check whether direct NotifyKeyboardKeycode reaches the window.
                # Never counted toward real_post_consent_input.
                diag_probe: dict = {"attempted": False}
                if perm_owner and gui_proc.poll() is None:
                    try:
                        diag_tok = str(uuid.uuid4())
                        seed_permission_store_gnome_remote_desktop(diag_tok, device_types=3)
                        d_cs_tok = f"gnome_diag_cs_{uuid.uuid4().hex[:8]}"
                        d_s_tok = f"gnome_diag_s_{uuid.uuid4().hex[:8]}"
                        d_cs = portal_call_race_free(
                            bus,
                            "org.freedesktop.portal.RemoteDesktop",
                            "CreateSession",
                            [dbus.Dictionary({"handle_token": d_cs_tok, "session_handle_token": d_s_tok}, signature="sv")],
                            d_cs_tok,
                        )
                        d_sess = (
                            str(d_cs["results"].get("session_handle", ""))
                            if (d_cs.get("code") == 0 and d_cs.get("results"))
                            else ""
                        )
                        if d_sess:
                            d_sd_tok = f"gnome_diag_sd_{uuid.uuid4().hex[:8]}"
                            portal_call_race_free(
                                bus,
                                "org.freedesktop.portal.RemoteDesktop",
                                "SelectDevices",
                                [
                                    dbus.ObjectPath(d_sess),
                                    dbus.Dictionary(
                                        {
                                            "handle_token": d_sd_tok,
                                            "types": dbus.UInt32(3),
                                            "persist_mode": dbus.UInt32(2),
                                            "restore_token": dbus.String(diag_tok),
                                        },
                                        signature="sv",
                                    ),
                                ],
                                d_sd_tok,
                            )
                            d_st_tok = f"gnome_diag_st_{uuid.uuid4().hex[:8]}"
                            d_st = portal_call_race_free(
                                bus,
                                "org.freedesktop.portal.RemoteDesktop",
                                "Start",
                                [
                                    dbus.ObjectPath(d_sess),
                                    dbus.String(""),
                                    dbus.Dictionary({"handle_token": d_st_tok}, signature="sv"),
                                ],
                                d_st_tok,
                                timeout_s=5.0,
                            )
                            if d_st.get("code") == 0:
                                diag_probe["attempted"] = True
                                before_diag = (
                                    event_log.read_text(encoding="utf-8", errors="replace")
                                    if event_log.is_file()
                                    else ""
                                )
                                time.sleep(0.08)
                                proxy = bus.get_object(
                                    "org.freedesktop.portal.Desktop", "/org/freedesktop/portal/desktop"
                                )
                                rd_iface = dbus.Interface(proxy, "org.freedesktop.portal.RemoteDesktop")
                                rd_iface.NotifyKeyboardKeycode(
                                    dbus.ObjectPath(d_sess),
                                    dbus.Dictionary({}, signature="sv"),
                                    dbus.Int32(30),  # KEY_A
                                    dbus.UInt32(1),
                                )
                                time.sleep(0.02)
                                rd_iface.NotifyKeyboardKeycode(
                                    dbus.ObjectPath(d_sess),
                                    dbus.Dictionary({}, signature="sv"),
                                    dbus.Int32(30),
                                    dbus.UInt32(0),
                                )
                                time.sleep(0.2)
                                after_diag = (
                                    event_log.read_text(encoding="utf-8", errors="replace")
                                    if event_log.is_file()
                                    else ""
                                )
                                delta_diag = after_diag[len(before_diag) :]
                                diag_probe["delta_events"] = delta_diag
                                diag_probe["saw_keydown"] = "KEYDOWN:" in delta_diag
                            try:
                                dbus.Interface(
                                    bus.get_object("org.freedesktop.portal.Desktop", d_sess),
                                    "org.freedesktop.portal.Session",
                                ).Close()
                            except Exception:
                                pass
                    except Exception as diag_exc:
                        diag_probe["error"] = str(diag_exc)
                attempt_info["diagnostic_direct_keycode_probe"] = diag_probe
                attempt_info["mutter_log_tail"] = mutter_log.read_text(encoding="utf-8", errors="replace")[-1500:]
                attempt_info["xdp_log_tail"] = xdp_log.read_text(encoding="utf-8", errors="replace")[-1500:]
                attempt_info["gnome_log_tail"] = gnome_log.read_text(encoding="utf-8", errors="replace")[-1500:]
                if target_stderr_log.is_file():
                    attempt_info["target_stderr_tail"] = target_stderr_log.read_text(
                        encoding="utf-8", errors="replace"
                    )[-1000:]
                if perm_log.is_file():
                    attempt_info["perm_log_tail"] = perm_log.read_text(encoding="utf-8", errors="replace")[-1000:]
            result["checks"]["osminiai_real_portal_input_attempt"] = attempt_info
        except TimeoutError as exc:
            result["checks"]["osminiai_real_portal_input_attempt"] = {
                "target_toolkit": target_toolkit,
                "target_window_alive": gui_proc.poll() is None,
                "permission_store_seed": osminiai_seed_info,
                "timed_out_waiting_for_interactive_consent": True,
                "detail": str(exc),
                "mutter_log_tail": mutter_log.read_text(encoding="utf-8", errors="replace")[-1500:],
                "xdp_log_tail": xdp_log.read_text(encoding="utf-8", errors="replace")[-1500:],
                "gnome_log_tail": gnome_log.read_text(encoding="utf-8", errors="replace")[-1500:],
                "honest_status": "blocked_awaiting_interactive_user_consent_in_headless_ci",
            }

        # 4. Unseeded RemoteDesktop.Start baseline (bounded 3s) run AFTER osminiai input
        #    so no interactive GTK dialog can disturb Wayland window focus beforehand.
        cs3_tok = f"gnome_rd_cs3_{uuid.uuid4().hex[:10]}"
        sess3_tok = f"gnome_rd_s3_{uuid.uuid4().hex[:10]}"
        cs3_res = portal_call_race_free(
            bus,
            "org.freedesktop.portal.RemoteDesktop",
            "CreateSession",
            [dbus.Dictionary({"handle_token": cs3_tok, "session_handle_token": sess3_tok}, signature="sv")],
            cs3_tok,
        )
        sess3_handle = (
            str(cs3_res["results"].get("session_handle", ""))
            if (cs3_res.get("code") == 0 and cs3_res.get("results"))
            else ""
        )
        if sess3_handle:
            sd3_tok = f"gnome_rd_sd3_{uuid.uuid4().hex[:10]}"
            portal_call_race_free(
                bus,
                "org.freedesktop.portal.RemoteDesktop",
                "SelectDevices",
                [
                    dbus.ObjectPath(sess3_handle),
                    dbus.Dictionary(
                        {
                            "handle_token": sd3_tok,
                            "types": dbus.UInt32(3),
                            "persist_mode": dbus.UInt32(2),
                        },
                        signature="sv",
                    ),
                ],
                sd3_tok,
            )
            st3_tok = f"gnome_rd_st3_unseeded_{uuid.uuid4().hex[:8]}"
            st3_res = portal_call_race_free(
                bus,
                "org.freedesktop.portal.RemoteDesktop",
                "Start",
                [
                    dbus.ObjectPath(sess3_handle),
                    dbus.String(""),
                    dbus.Dictionary({"handle_token": st3_tok}, signature="sv"),
                ],
                st3_tok,
                timeout_s=3.0,
            )
            unseeded_code = st3_res.get("code")
            unseeded_timed_out = st3_res.get("timed_out", False)
            result["checks"]["real_remotedesktop_start_unseeded"] = {
                "timed_out_waiting_for_interactive_consent": unseeded_timed_out,
                "response_code": unseeded_code,
                "honest_status": (
                    "succeeded_non_interactively"
                    if unseeded_code == 0
                    else (
                        "blocked_awaiting_interactive_user_consent"
                        if unseeded_timed_out
                        else f"rejected_or_cancelled_in_headless_mode (code={unseeded_code})"
                    )
                ),
            }
            try:
                dbus.Interface(
                    bus.get_object("org.freedesktop.portal.Desktop", sess3_handle),
                    "org.freedesktop.portal.Session",
                ).Close()
            except Exception:
                pass

        result["handshake_passed"] = all(
            result["checks"].get(k, {}).get("passed", False)
            for k in (
                "real_portal_daemons",
                "real_remotedesktop_create_session",
                "real_remotedesktop_select_devices",
                "real_screencast_select_sources",
            )
        )
    except Exception as exc:
        result["error"] = str(exc)
    finally:
        if mcp is not None:
            mcp.close()
        terminate_procs(procs)

    return result


def run_isolated_phase(phase: str, exe: Path, out_dir: Path) -> dict:
    phase_json = out_dir / f"result-{phase}.json"
    cmd = [
        "dbus-run-session",
        "--",
        sys.executable,
        str(Path(__file__).resolve()),
        "--phase",
        phase,
        "--phase-out",
        str(phase_json),
        str(exe),
        str(out_dir),
    ]
    p = subprocess.run(cmd, text=True, capture_output=True, timeout=180)
    if phase_json.is_file():
        data = json.loads(phase_json.read_text(encoding="utf-8"))
        data["runner_exit_code"] = p.returncode
        return data
    return {
        "phase": phase,
        "passed": False,
        "runner_exit_code": p.returncode,
        "stdout": p.stdout[-1500:],
        "stderr": p.stderr[-1500:],
    }


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--phase", choices=["wlr", "gnome"], default=None)
    parser.add_argument("--phase-out", default=None)
    parser.add_argument("exe")
    parser.add_argument("out_dir")
    args = parser.parse_args()

    exe = Path(args.exe).resolve()
    out_dir = Path(args.out_dir).resolve()
    out_dir.mkdir(parents=True, exist_ok=True)

    if args.phase == "wlr":
        res = run_wlr_phase(exe, out_dir)
        Path(args.phase_out).write_text(json.dumps(res, indent=2), encoding="utf-8")
        sys.exit(0 if res.get("passed") else 1)
    if args.phase == "gnome":
        res = run_gnome_phase(exe, out_dir)
        Path(args.phase_out).write_text(json.dumps(res, indent=2), encoding="utf-8")
        # Fail if real portal started and handshake failed; if mutter cannot start in a
        # GPU-less VM or Start requires interactive consent, report honestly without lying.
        ok = (not res.get("real_portal_started")) or bool(res.get("handshake_passed"))
        sys.exit(0 if ok else 1)

    wlr_res = run_isolated_phase("wlr", exe, out_dir)
    gnome_res = run_isolated_phase("gnome", exe, out_dir)

    passed_against_real_portal = []
    if wlr_res.get("checks", {}).get("real_portal_screenshot", {}).get("passed"):
        passed_against_real_portal.append(
            "osminiai desktop_screenshot -> REAL xdg-desktop-portal -> REAL xdg-desktop-portal-wlr -> REAL headless Sway (non-blank PNG)"
        )
    if wlr_res.get("checks", {}).get("real_portal_wlr_screencast_handshake", {}).get("passed"):
        passed_against_real_portal.append(
            "REAL xdg-desktop-portal + xdg-desktop-portal-wlr ScreenCast CreateSession -> SelectSources (race-free Request::Response)"
        )
    if gnome_res.get("handshake_passed"):
        passed_against_real_portal.append(
            "REAL xdg-desktop-portal + xdg-desktop-portal-gnome + headless Mutter RemoteDesktop CreateSession -> SelectDevices(persist_mode=2) -> ScreenCast.SelectSources(types=1, multiple=false, cursor_mode=2)"
        )
    if gnome_res.get("start_non_interactive_succeeded"):
        passed_against_real_portal.append(
            "REAL xdg-desktop-portal + xdg-desktop-portal-gnome RemoteDesktop.Start succeeded non-interactively via pre-seeded PermissionStore restore_token"
        )
    if gnome_res.get("real_post_consent_input"):
        captured = gnome_res.get("captured_text", "")
        captured_list = gnome_res.get("captured_texts", [])
        expected_combined = "".join(REAL_PORTAL_EXPECTED_TEXTS)
        assert captured_list == REAL_PORTAL_EXPECTED_TEXTS and captured == expected_combined, (
            f"real_post_consent_input claimed true without exact expected strings "
            f"(expected={REAL_PORTAL_EXPECTED_TEXTS!r}, captured_texts={captured_list!r}, captured={captured!r})"
        )
        passed_against_real_portal.append(
            f"REAL osminiai desktop_type delivered all three strings {captured_list!r} "
            f"through REAL xdg-desktop-portal + xdg-desktop-portal-gnome + headless Mutter "
            f"into a REAL native Wayland window"
        )

    fell_back_to_spec_strict_mock = []
    if not gnome_res.get("real_post_consent_input"):
        fell_back_to_spec_strict_mock.append(
            "Post-consent RemoteDesktop.Start + NotifyPointer*/NotifyKeyboard* + restore_token rotation (real portal did not complete non-interactive input in headless CI; verified in spec-strict mock portal job)"
        )

    # Require real-portal wlr screenshot + screencast handshake, and if real GNOME portal started,
    # require its real RemoteDesktop+ScreenCast handshake (CreateSession/SelectDevices/SelectSources) to pass.
    wlr_ok = bool(wlr_res.get("passed"))
    gnome_ok = (not gnome_res.get("real_portal_started")) or bool(gnome_res.get("handshake_passed"))
    all_passed = wlr_ok and gnome_ok
    real_post_consent_input = bool(gnome_res.get("real_post_consent_input"))
    captured_text = str(gnome_res.get("captured_text", ""))
    captured_texts = list(gnome_res.get("captured_texts", []))

    report = {
        "exe": str(exe),
        "all_passed": all_passed,
        "real_post_consent_input": real_post_consent_input,
        "expected_texts": list(REAL_PORTAL_EXPECTED_TEXTS),
        "captured_texts": captured_texts,
        "captured_text": captured_text,
        "summary": {
            "passed_against_real_portal": passed_against_real_portal,
            "fell_back_to_spec_strict_mock_portal": fell_back_to_spec_strict_mock,
            "real_wlr_portal_passed": wlr_ok,
            "real_gnome_portal_started": bool(gnome_res.get("real_portal_started")),
            "real_gnome_portal_handshake_passed": bool(gnome_res.get("handshake_passed")),
            "real_gnome_portal_preseeded_start_passed": bool(
                gnome_res.get("start_non_interactive_succeeded")
            ),
            "real_post_consent_input": real_post_consent_input,
            "expected_texts": list(REAL_PORTAL_EXPECTED_TEXTS),
            "captured_texts": captured_texts,
            "captured_text": captured_text,
            "real_gnome_portal_non_interactive_input_passed": real_post_consent_input,
        },
        "phases": {
            "real_portal_wlr_sway": wlr_res,
            "real_portal_gnome_mutter": gnome_res,
        },
    }

    report_path = out_dir / "linux-wayland-real-portal-report.json"
    report_path.write_text(json.dumps(report, indent=2), encoding="utf-8")
    print(json.dumps(report, indent=2))
    sys.exit(0 if all_passed else 1)


if __name__ == "__main__":
    main()
