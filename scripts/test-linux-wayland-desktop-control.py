#!/usr/bin/env python3
"""Real Linux Wayland headless desktop control end-to-end verification runner.

Runs inside a dbus-run-session with a real headless Sway Wayland compositor
(WLR_BACKENDS=headless, WLR_LIBINPUT_NO_DEVICES=1, WLR_RENDERER=pixman) and proves:
  (a) The osminiai binary has zero GTK/WebKitGTK/SDL shared library dependencies.
  (b) On Wayland without xdg-desktop-portal, screenshot and input fail with clear,
      plain-language errors naming org.freedesktop.portal.Screenshot and
      org.freedesktop.portal.RemoteDesktop.
  (c) On Wayland without Sway IPC (SWAYSOCK unset), desktop_windows returns an
      honest unsupported error explaining that xdg-desktop-portal does not expose
      global window listing/focus (never fakes a window list).
  (d) Under Sway (SWAYSOCK set), desktop_windows discovers a real native Wayland
      GUI target window while excluding a running forbidden Wayland terminal (foot).
  (e) Against a faithful org.freedesktop.portal.Desktop D-Bus service on the live
      session bus (using real `grim` Wayland screenshot capture against headless
      Sway and enforcing real D-Bus sender ownership & unicast Request::Response):
      - Power OFF refuses all desktop_* tools with zero portal D-Bus calls.
      - Unapproved screenshot/input calls are refused with approval IDs and zero
        portal Screenshot/Notify* calls before owner approval.
      - Approved desktop_screenshot returns a real non-blank PNG captured from the
        live headless Sway compositor, cleans up the portal temp file, and enforces
        single-use approval.
      - Approved desktop_click, desktop_right_click, desktop_double_click,
        desktop_scroll, desktop_type, and desktop_key ("Enter", "Ctrl+A") reuse a
        single RemoteDesktop session (CreateSession -> SelectDevices -> Start) from
        the same D-Bus unique sender and deliver exact Notify* method calls.
      - After Session::Closed invalidates the session, the next approved input
        cleanly recreates the RemoteDesktop session and succeeds.
      - Generic Wayland (SWAYSOCK unset) supports approval-gated input via the
        explicit "wayland-portal" target.
      - Turning desktop power off revokes active leases immediately.
"""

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
import zlib
from pathlib import Path

WAYLAND_TARGET_C = r"""
#include <SDL2/SDL.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>

static volatile sig_atomic_t g_running = 1;

static void on_sig(int sig) {
    (void)sig;
    g_running = 0;
}

static void draw_ui(SDL_Window *win) {
    SDL_Surface *surf = SDL_GetWindowSurface(win);
    if (!surf) return;
    SDL_FillRect(surf, NULL, SDL_MapRGB(surf->format, 0x1e, 0x3a, 0x5f));
    SDL_Rect header = {24, 24, 552, 54};
    SDL_FillRect(surf, &header, SDL_MapRGB(surf->format, 0x65, 0xed, 0xbb));
    SDL_Rect entry = {36, 110, 528, 72};
    SDL_FillRect(surf, &entry, SDL_MapRGB(surf->format, 0xff, 0xff, 0xff));
    SDL_Rect accent = {36, 206, 528, 44};
    SDL_FillRect(surf, &accent, SDL_MapRGB(surf->format, 0xff, 0xd1, 0x66));
    SDL_UpdateWindowSurface(win);
}

int main(void) {
    signal(SIGTERM, on_sig);
    signal(SIGINT, on_sig);

    SDL_SetHint(SDL_HINT_VIDEODRIVER, "wayland");
    SDL_SetHint(SDL_HINT_APP_NAME, "WaylandTarget");
    if (SDL_Init(SDL_INIT_VIDEO) != 0) {
        fprintf(stderr, "SDL_Init failed: %s\n", SDL_GetError());
        return 1;
    }

    SDL_Window *win = SDL_CreateWindow(
        "Linux Wayland Desktop Target",
        SDL_WINDOWPOS_UNDEFINED,
        SDL_WINDOWPOS_UNDEFINED,
        600,
        300,
        SDL_WINDOW_SHOWN
    );
    if (!win) {
        fprintf(stderr, "SDL_CreateWindow failed: %s\n", SDL_GetError());
        SDL_Quit();
        return 1;
    }

    draw_ui(win);

    SDL_Event ev;
    while (g_running) {
        while (SDL_PollEvent(&ev)) {
            if (ev.type == SDL_QUIT) {
                g_running = 0;
            } else if (ev.type == SDL_WINDOWEVENT) {
                draw_ui(win);
            }
        }
        SDL_Delay(25);
    }

    SDL_DestroyWindow(win);
    SDL_Quit();
    return 0;
}
"""

PORTAL_HARNESS_PY = r'''#!/usr/bin/env python3
"""Spec-strict org.freedesktop.portal.Desktop test harness on the session D-Bus.

Implements org.freedesktop.portal.Screenshot (backed by real `grim` capture
against the live headless Sway compositor), org.freedesktop.portal.RemoteDesktop
(v2), and org.freedesktop.portal.ScreenCast (v4), enforcing real xdg-desktop-portal
1.18+ rules:
  - Requires valid handle_token on every request method and emits Request::Response
    synchronously BEFORE returning the method reply to catch signal-race bugs
    (clients that subscribe after the call will miss the signal).
  - Enforces CreateSession -> RemoteDesktop.SelectDevices -> ScreenCast.SelectSources
    -> RemoteDesktop.Start order on the same session_handle.
  - Rejects RemoteDesktop.Start if SelectDevices or ScreenCast.SelectSources was
    omitted.
  - Rejects persist_mode != 0 or restore_token on ScreenCast.SelectSources for a
    RemoteDesktop session (matching xdg-desktop-portal src/screen-cast.c).
  - Issues single-use restore_token values when persist_mode == 2 on SelectDevices
    and verifies restore_token replay & rotation on recreated sessions.
  - Rejects NotifyPointerMotionAbsolute with unknown stream IDs (such as 0).
  - Enforces real D-Bus sender ownership, Session::Close / Session::Closed, and
    sender disconnect cleanup.
"""

import json
import os
import re
import subprocess
import sys
import tempfile
import uuid
from pathlib import Path

import dbus
import dbus.lowlevel
import dbus.mainloop.glib
import dbus.service
from gi.repository import GLib

PORTAL_BUS = "org.freedesktop.portal.Desktop"
PORTAL_PATH = "/org/freedesktop/portal/desktop"
SCREENSHOT_IFACE = "org.freedesktop.portal.Screenshot"
REMOTE_DESKTOP_IFACE = "org.freedesktop.portal.RemoteDesktop"
SCREENCAST_IFACE = "org.freedesktop.portal.ScreenCast"
REQUEST_IFACE = "org.freedesktop.portal.Request"
SESSION_IFACE = "org.freedesktop.portal.Session"
PROPS_IFACE = "org.freedesktop.DBus.Properties"
CONTROL_IFACE = "org.osminiai.PortalTestControl"

TOKEN_RE = re.compile(r"^[A-Za-z0-9_]+$")


def sender_token(sender: str) -> str:
    return sender.lstrip(":").replace(".", "_")


def unwrap_py(val):
    if isinstance(val, dbus.Boolean):
        return bool(val)
    if isinstance(val, (dbus.Byte, dbus.Int16, dbus.UInt16, dbus.Int32, dbus.UInt32, dbus.Int64, dbus.UInt64)):
        return int(val)
    if isinstance(val, dbus.Double):
        return float(val)
    if isinstance(val, (dbus.String, dbus.ObjectPath, dbus.Signature)):
        return str(val)
    if isinstance(val, dbus.Dictionary):
        return {str(k): unwrap_py(v) for k, v in val.items()}
    if isinstance(val, (dbus.Array, dbus.Struct, list, tuple)):
        return [unwrap_py(x) for x in val]
    return val


class SessionObject(dbus.service.Object):
    def __init__(self, bus, path, portal):
        super().__init__(bus, path)
        self._path = path
        self._portal = portal

    @dbus.service.method(SESSION_IFACE, in_signature="", out_signature="", sender_keyword="sender")
    def Close(self, sender=None):
        self._portal.close_session(self._path, sender=sender, reason="client_close")


class PortalDesktop(dbus.service.Object):
    def __init__(self, bus, out_dir: Path):
        super().__init__(bus, PORTAL_PATH)
        self.bus = bus
        self.out_dir = out_dir
        self.events = []
        self.sessions = {}
        self.session_objs = {}
        self.valid_restore_tokens = set()
        bus.add_signal_receiver(
            self._on_name_owner_changed,
            dbus_interface="org.freedesktop.DBus",
            signal_name="NameOwnerChanged",
        )

    def _on_name_owner_changed(self, name, old_owner, new_owner):
        if old_owner and not new_owner:
            for spath, info in list(self.sessions.items()):
                if info["owner"] == str(old_owner) and not info["closed"]:
                    info["closed"] = True
                    self.events.append({
                        "event": "session_closed_on_disconnect",
                        "session_handle": spath,
                        "owner": str(old_owner),
                    })

    def _require_handle_token(self, opts: dict, method_name: str) -> str:
        tok = opts.get("handle_token")
        if not isinstance(tok, str) or not TOKEN_RE.match(tok):
            raise dbus.exceptions.DBusException(
                f"{method_name} requires a valid handle_token for race-free Request::Response subscription",
                name="org.freedesktop.DBus.Error.InvalidArgs",
            )
        return tok

    def _emit_request_response_now(self, request_path: str, dest: str, code: int, results: dict):
        # Emit synchronously BEFORE the method returns so any client that
        # subscribes AFTER calling the method misses the signal and fails.
        sig = dbus.lowlevel.SignalMessage(request_path, REQUEST_IFACE, "Response")
        sig.set_destination(dest)
        sig.append(
            dbus.UInt32(code),
            dbus.Dictionary(results, signature="sv"),
            signature="ua{sv}",
        )
        self.bus.send_message(sig)
        self.bus.flush()

    def _emit_session_closed(self, session_path: str, dest: str):
        sig = dbus.lowlevel.SignalMessage(session_path, SESSION_IFACE, "Closed")
        sig.set_destination(dest)
        sig.append(dbus.Dictionary({}, signature="sv"), signature="a{sv}")
        self.bus.send_message(sig)
        self.bus.flush()

    def close_session(self, session_path: str, sender=None, reason="closed"):
        info = self.sessions.get(session_path)
        if not info:
            return
        info["closed"] = True
        self.events.append({
            "method": "Session.Close",
            "session_handle": session_path,
            "sender": str(sender) if sender else "",
            "reason": reason,
        })

    def _require_session(self, session_handle: str, sender: str, require_started: bool = False):
        spath = str(session_handle)
        info = self.sessions.get(spath)
        if info is None or info["closed"]:
            raise dbus.exceptions.DBusException(
                "Session is closed or does not exist",
                name="org.freedesktop.DBus.Error.InvalidArgs",
            )
        if info["owner"] != str(sender):
            raise dbus.exceptions.DBusException(
                "Session does not belong to caller",
                name="org.freedesktop.DBus.Error.AccessDenied",
            )
        if require_started and not info["started"]:
            raise dbus.exceptions.DBusException(
                "Session has not been started",
                name="org.freedesktop.DBus.Error.Failed",
            )
        return spath, info

    @dbus.service.method(PROPS_IFACE, in_signature="ss", out_signature="v")
    def Get(self, interface, prop):
        iface = str(interface)
        name = str(prop)
        if iface == SCREENSHOT_IFACE and name == "version":
            return dbus.UInt32(2, variant_level=1)
        if iface == REMOTE_DESKTOP_IFACE:
            if name == "version":
                return dbus.UInt32(2, variant_level=1)
            if name == "AvailableDeviceTypes":
                return dbus.UInt32(3, variant_level=1)
        if iface == SCREENCAST_IFACE:
            if name == "version":
                return dbus.UInt32(4, variant_level=1)
            if name == "AvailableSourceTypes":
                return dbus.UInt32(3, variant_level=1)
            if name == "AvailableCursorModes":
                return dbus.UInt32(7, variant_level=1)
        raise dbus.exceptions.DBusException(
            f"Unknown property {iface}.{name}",
            name="org.freedesktop.DBus.Error.InvalidArgs",
        )

    @dbus.service.method(PROPS_IFACE, in_signature="s", out_signature="a{sv}")
    def GetAll(self, interface):
        iface = str(interface)
        if iface == SCREENSHOT_IFACE:
            return dbus.Dictionary({"version": dbus.UInt32(2)}, signature="sv")
        if iface == REMOTE_DESKTOP_IFACE:
            return dbus.Dictionary({
                "version": dbus.UInt32(2),
                "AvailableDeviceTypes": dbus.UInt32(3),
            }, signature="sv")
        if iface == SCREENCAST_IFACE:
            return dbus.Dictionary({
                "version": dbus.UInt32(4),
                "AvailableSourceTypes": dbus.UInt32(3),
                "AvailableCursorModes": dbus.UInt32(7),
            }, signature="sv")
        return dbus.Dictionary({}, signature="sv")

    @dbus.service.method(SCREENSHOT_IFACE, in_signature="sa{sv}", out_signature="o", sender_keyword="sender")
    def Screenshot(self, parent_window, options, sender=None):
        opts = unwrap_py(options)
        tok = self._require_handle_token(opts, "Screenshot")
        req_path = f"/org/freedesktop/portal/desktop/request/{sender_token(str(sender))}/{tok}"
        fd, tmp_name = tempfile.mkstemp(prefix="osminiai-wayland-portal-", suffix=".png", dir="/tmp")
        os.close(fd)
        p = subprocess.run(["grim", tmp_name], capture_output=True, text=True, timeout=15)
        ok = p.returncode == 0 and Path(tmp_name).is_file() and Path(tmp_name).stat().st_size > 0
        self.events.append({
            "method": "Screenshot",
            "sender": str(sender),
            "parent_window": str(parent_window),
            "options": opts,
            "tmp_path": tmp_name,
            "grim_ok": ok,
            "grim_stderr": p.stderr.strip(),
        })
        if ok:
            self._emit_request_response_now(
                req_path,
                str(sender),
                0,
                {"uri": dbus.String(f"file://{tmp_name}")},
            )
        else:
            self._emit_request_response_now(req_path, str(sender), 2, {})
        return dbus.ObjectPath(req_path)

    @dbus.service.method(REMOTE_DESKTOP_IFACE, in_signature="a{sv}", out_signature="o", sender_keyword="sender")
    def CreateSession(self, options, sender=None):
        opts = unwrap_py(options)
        tok = self._require_handle_token(opts, "RemoteDesktop.CreateSession")
        sess_tok = opts.get("session_handle_token") or uuid.uuid4().hex
        st = sender_token(str(sender))
        req_path = f"/org/freedesktop/portal/desktop/request/{st}/{tok}"
        session_path = f"/org/freedesktop/portal/desktop/session/{st}/{sess_tok}"
        self.sessions[session_path] = {
            "owner": str(sender),
            "devices_selected": False,
            "sources_selected": False,
            "persist_mode": 0,
            "restored": False,
            "started": False,
            "closed": False,
            "stream_id": 101,
        }
        if session_path not in self.session_objs:
            self.session_objs[session_path] = SessionObject(self.bus, session_path, self)
        self.events.append({
            "method": "CreateSession",
            "sender": str(sender),
            "session_handle": session_path,
            "options": opts,
        })
        self._emit_request_response_now(
            req_path,
            str(sender),
            0,
            {"session_handle": dbus.String(session_path)},
        )
        return dbus.ObjectPath(req_path)

    @dbus.service.method(REMOTE_DESKTOP_IFACE, in_signature="oa{sv}", out_signature="o", sender_keyword="sender")
    def SelectDevices(self, session_handle, options, sender=None):
        spath, info = self._require_session(session_handle, sender, require_started=False)
        if info["started"] or info["devices_selected"]:
            raise dbus.exceptions.DBusException(
                "SelectDevices can only be called once before Start",
                name="org.freedesktop.DBus.Error.Failed",
            )
        opts = unwrap_py(options)
        tok = self._require_handle_token(opts, "RemoteDesktop.SelectDevices")
        req_path = f"/org/freedesktop/portal/desktop/request/{sender_token(str(sender))}/{tok}"
        persist_mode = int(opts.get("persist_mode", 0))
        if persist_mode not in (0, 1, 2):
            raise dbus.exceptions.DBusException(
                f"Invalid persist_mode {persist_mode}",
                name="org.freedesktop.DBus.Error.InvalidArgs",
            )
        info["persist_mode"] = persist_mode
        supplied_token = opts.get("restore_token")
        restored = False
        if isinstance(supplied_token, str) and supplied_token in self.valid_restore_tokens:
            self.valid_restore_tokens.remove(supplied_token)
            restored = True
        info["restored"] = restored
        info["devices_selected"] = True
        self.events.append({
            "method": "SelectDevices",
            "sender": str(sender),
            "session_handle": spath,
            "options": opts,
            "restored": restored,
        })
        self._emit_request_response_now(req_path, str(sender), 0, {})
        return dbus.ObjectPath(req_path)

    @dbus.service.method(SCREENCAST_IFACE, in_signature="oa{sv}", out_signature="o", sender_keyword="sender")
    def SelectSources(self, session_handle, options, sender=None):
        spath, info = self._require_session(session_handle, sender, require_started=False)
        if info["started"] or info["sources_selected"]:
            raise dbus.exceptions.DBusException(
                "ScreenCast.SelectSources can only be called once before Start",
                name="org.freedesktop.DBus.Error.Failed",
            )
        if not info["devices_selected"]:
            raise dbus.exceptions.DBusException(
                "RemoteDesktop.SelectDevices must be called before ScreenCast.SelectSources",
                name="org.freedesktop.DBus.Error.Failed",
            )
        opts = unwrap_py(options)
        tok = self._require_handle_token(opts, "ScreenCast.SelectSources")
        # Enforce real xdg-desktop-portal 1.18 src/screen-cast.c rule:
        # Remote desktop sessions cannot pass persist_mode != 0 or restore_token here.
        if int(opts.get("persist_mode", 0)) != 0 or "restore_token" in opts:
            raise dbus.exceptions.DBusException(
                "Remote desktop sessions cannot persist via ScreenCast.SelectSources",
                name="org.freedesktop.DBus.Error.InvalidArgs",
            )
        if "cursor_mode" in opts and int(opts["cursor_mode"]) not in (1, 2, 4):
            raise dbus.exceptions.DBusException(
                f"Invalid cursor_mode {opts['cursor_mode']}",
                name="org.freedesktop.DBus.Error.InvalidArgs",
            )
        req_path = f"/org/freedesktop/portal/desktop/request/{sender_token(str(sender))}/{tok}"
        info["sources_selected"] = True
        self.events.append({
            "method": "ScreenCast.SelectSources",
            "sender": str(sender),
            "session_handle": spath,
            "options": opts,
        })
        self._emit_request_response_now(req_path, str(sender), 0, {})
        return dbus.ObjectPath(req_path)

    @dbus.service.method(REMOTE_DESKTOP_IFACE, in_signature="osa{sv}", out_signature="o", sender_keyword="sender")
    def Start(self, session_handle, parent_window, options, sender=None):
        spath, info = self._require_session(session_handle, sender, require_started=False)
        if info["started"]:
            raise dbus.exceptions.DBusException(
                "Session already started",
                name="org.freedesktop.DBus.Error.Failed",
            )
        if not info["devices_selected"]:
            raise dbus.exceptions.DBusException(
                "SelectDevices must be called before Start",
                name="org.freedesktop.DBus.Error.Failed",
            )
        if not info["sources_selected"]:
            raise dbus.exceptions.DBusException(
                "ScreenCast.SelectSources must be called before RemoteDesktop.Start to obtain streams",
                name="org.freedesktop.DBus.Error.Failed",
            )
        opts = unwrap_py(options)
        tok = self._require_handle_token(opts, "RemoteDesktop.Start")
        req_path = f"/org/freedesktop/portal/desktop/request/{sender_token(str(sender))}/{tok}"
        info["started"] = True
        stream_props = dbus.Dictionary(
            {
                "position": dbus.Struct((dbus.Int32(0), dbus.Int32(0)), signature="ii"),
                "size": dbus.Struct((dbus.Int32(1280), dbus.Int32(800)), signature="ii"),
                "source_type": dbus.UInt32(1),
            },
            signature="sv",
        )
        streams = dbus.Array(
            [dbus.Struct((dbus.UInt32(info["stream_id"]), stream_props), signature="ua{sv}")],
            signature="(ua{sv})",
        )
        results = {
            "devices": dbus.UInt32(3),
            "streams": streams,
        }
        issued_token = None
        if info["persist_mode"] == 2:
            issued_token = f"rtok_{uuid.uuid4().hex}"
            self.valid_restore_tokens.add(issued_token)
            results["restore_token"] = dbus.String(issued_token)
        self.events.append({
            "method": "Start",
            "sender": str(sender),
            "session_handle": spath,
            "parent_window": str(parent_window),
            "options": opts,
            "restored": info["restored"],
            "issued_restore_token": issued_token,
        })
        self._emit_request_response_now(req_path, str(sender), 0, results)
        return dbus.ObjectPath(req_path)

    @dbus.service.method(REMOTE_DESKTOP_IFACE, in_signature="oa{sv}udd", out_signature="", sender_keyword="sender")
    def NotifyPointerMotionAbsolute(self, session_handle, options, stream, x, y, sender=None):
        spath, info = self._require_session(session_handle, sender, require_started=True)
        if int(stream) != info["stream_id"]:
            raise dbus.exceptions.DBusException(
                f"Unknown ScreenCast stream node_id {int(stream)} (expected {info['stream_id']})",
                name="org.freedesktop.DBus.Error.InvalidArgs",
            )
        if float(x) < 0 or float(y) < 0 or float(x) >= 1280 or float(y) >= 800:
            raise dbus.exceptions.DBusException(
                "Pointer coordinates out of stream bounds",
                name="org.freedesktop.DBus.Error.InvalidArgs",
            )
        self.events.append({
            "method": "NotifyPointerMotionAbsolute",
            "sender": str(sender),
            "session_handle": spath,
            "stream": int(stream),
            "x": float(x),
            "y": float(y),
        })

    @dbus.service.method(REMOTE_DESKTOP_IFACE, in_signature="oa{sv}dd", out_signature="", sender_keyword="sender")
    def NotifyPointerMotion(self, session_handle, options, dx, dy, sender=None):
        spath, _ = self._require_session(session_handle, sender, require_started=True)
        self.events.append({
            "method": "NotifyPointerMotion",
            "sender": str(sender),
            "session_handle": spath,
            "dx": float(dx),
            "dy": float(dy),
        })

    @dbus.service.method(REMOTE_DESKTOP_IFACE, in_signature="oa{sv}iu", out_signature="", sender_keyword="sender")
    def NotifyPointerButton(self, session_handle, options, button, state, sender=None):
        spath, _ = self._require_session(session_handle, sender, require_started=True)
        self.events.append({
            "method": "NotifyPointerButton",
            "sender": str(sender),
            "session_handle": spath,
            "button": int(button),
            "state": int(state),
        })

    @dbus.service.method(REMOTE_DESKTOP_IFACE, in_signature="oa{sv}dd", out_signature="", sender_keyword="sender")
    def NotifyPointerAxis(self, session_handle, options, dx, dy, sender=None):
        spath, _ = self._require_session(session_handle, sender, require_started=True)
        self.events.append({
            "method": "NotifyPointerAxis",
            "sender": str(sender),
            "session_handle": spath,
            "dx": float(dx),
            "dy": float(dy),
            "options": unwrap_py(options),
        })

    @dbus.service.method(REMOTE_DESKTOP_IFACE, in_signature="oa{sv}iu", out_signature="", sender_keyword="sender")
    def NotifyKeyboardKeysym(self, session_handle, options, keysym, state, sender=None):
        spath, _ = self._require_session(session_handle, sender, require_started=True)
        self.events.append({
            "method": "NotifyKeyboardKeysym",
            "sender": str(sender),
            "session_handle": spath,
            "keysym": int(keysym),
            "state": int(state),
        })

    @dbus.service.method(REMOTE_DESKTOP_IFACE, in_signature="oa{sv}iu", out_signature="", sender_keyword="sender")
    def NotifyKeyboardKeycode(self, session_handle, options, keycode, state, sender=None):
        spath, _ = self._require_session(session_handle, sender, require_started=True)
        self.events.append({
            "method": "NotifyKeyboardKeycode",
            "sender": str(sender),
            "session_handle": spath,
            "keycode": int(keycode),
            "state": int(state),
        })

    @dbus.service.method(CONTROL_IFACE, in_signature="", out_signature="s")
    def GetEvents(self):
        return json.dumps(self.events)

    @dbus.service.method(CONTROL_IFACE, in_signature="", out_signature="u")
    def ForceCloseSessions(self):
        closed_count = 0
        for spath, info in list(self.sessions.items()):
            if not info["closed"]:
                info["closed"] = True
                self._emit_session_closed(spath, info["owner"])
                closed_count += 1
        self.events.append({
            "event": "force_closed_sessions",
            "count": closed_count,
        })
        return dbus.UInt32(closed_count)


def main():
    out_dir = Path(sys.argv[1])
    ready_file = Path(sys.argv[2])
    dbus.mainloop.glib.DBusGMainLoop(set_as_default=True)
    bus = dbus.SessionBus()
    _bus_name = dbus.service.BusName(PORTAL_BUS, bus, do_not_queue=True)
    _portal = PortalDesktop(bus, out_dir)
    ready_file.write_text("ready\n", encoding="utf-8")
    loop = GLib.MainLoop()
    loop.run()


if __name__ == "__main__":
    main()
'''


def compile_wayland_target(build_dir: Path) -> Path:
    build_dir.mkdir(parents=True, exist_ok=True)
    src = build_dir / "wayland_target.c"
    out_bin = build_dir / "wayland-target"
    src.write_text(WAYLAND_TARGET_C, encoding="utf-8")

    p = subprocess.run(
        ["pkg-config", "--cflags", "--libs", "sdl2"],
        text=True,
        capture_output=True,
    )
    flags = p.stdout.strip().split() if (p.returncode == 0 and p.stdout.strip()) else ["-lSDL2"]
    cmd = ["gcc", "-O2", "-Wall", "-Wextra", str(src), "-o", str(out_bin), *flags]
    res = subprocess.run(cmd, text=True, capture_output=True)
    if res.returncode != 0 or not out_bin.is_file():
        raise RuntimeError(f"failed to compile wayland-target: {res.stderr}\n{res.stdout}")
    return out_bin.resolve()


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
                "clientInfo": {"name": "linux-wayland-desktop-e2e", "version": "1"},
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


def portal_control_call(method: str) -> str:
    import dbus

    bus = dbus.SessionBus()
    proxy = bus.get_object("org.freedesktop.portal.Desktop", "/org/freedesktop/portal/desktop")
    iface = dbus.Interface(proxy, "org.osminiai.PortalTestControl")
    fn = getattr(iface, method)
    return str(fn())


def check_binary_no_gtk_webkit(exe: Path) -> dict:
    p = subprocess.run(["ldd", str(exe)], text=True, capture_output=True, check=False)
    lines = p.stdout.splitlines()
    forbidden_libs = [
        line.strip()
        for line in lines
        if any(tok in line.lower() for tok in ("libgtk", "webkit", "libgdk", "libsdl"))
    ]
    return {
        "ldd_exit": p.returncode,
        "forbidden_libs": forbidden_libs,
        "passed": p.returncode == 0 and len(forbidden_libs) == 0,
    }


def main() -> None:
    if len(sys.argv) < 3:
        raise SystemExit("usage: test-linux-wayland-desktop-control.py <osminiai_bin> <out_dir>")

    exe = Path(sys.argv[1]).resolve()
    out_dir = Path(sys.argv[2]).resolve()
    out_dir.mkdir(parents=True, exist_ok=True)
    home = out_dir / "home"
    home.mkdir(exist_ok=True)

    if not os.environ.get("DBUS_SESSION_BUS_ADDRESS"):
        raise SystemExit("DBUS_SESSION_BUS_ADDRESS is not set; run under dbus-run-session")

    runtime_dir = out_dir / "xdg-runtime"
    runtime_dir.mkdir(mode=0o700, exist_ok=True)
    os.chmod(runtime_dir, stat.S_IRWXU)

    sway_conf = out_dir / "sway.conf"
    sway_conf.write_text(
        "xwayland disable\n"
        "output HEADLESS-1 mode 1280x800\n"
        "output * bg #243b55 solid_color\n"
        "default_border normal 2\n",
        encoding="utf-8",
    )

    base_env = dict(os.environ)
    base_env.pop("DISPLAY", None)
    base_env["XDG_RUNTIME_DIR"] = str(runtime_dir)
    base_env["XDG_SESSION_TYPE"] = "wayland"
    base_env["WLR_BACKENDS"] = "headless"
    base_env["WLR_LIBINPUT_NO_DEVICES"] = "1"
    base_env["WLR_RENDERER"] = "pixman"
    base_env["XKB_DEFAULT_LAYOUT"] = "us"
    base_env["OSMINIAI_HOME"] = str(home)

    report: dict = {
        "exe": str(exe),
        "dbus_session_bus_address": base_env["DBUS_SESSION_BUS_ADDRESS"],
        "honesty_notes": {
            "real_components": [
                "Headless Sway Wayland compositor (WLR_BACKENDS=headless, WLR_LIBINPUT_NO_DEVICES=1, WLR_RENDERER=pixman)",
                "Real Sway IPC (swaymsg -t get_tree / focus) for Wayland window discovery and focus verification",
                "Real native Wayland GUI window (wayland-target via SDL2 wl_shm) and real Wayland terminal (foot)",
                "Real Wayland framebuffer capture via grim (wlr-screencopy) producing the PNG returned by org.freedesktop.portal.Screenshot",
                "Real dbus-daemon session bus (dbus-run-session) and osminiai pure-Rust D-Bus 1.0 client",
            ],
            "mocked_components": [
                "Spec-strict org.freedesktop.portal.Desktop D-Bus test harness on the session bus (backs Screenshot with real grim capture; enforces CreateSession -> SelectDevices -> ScreenCast.SelectSources -> Start order; rejects persist_mode/restore_token on ScreenCast.SelectSources per xdg-desktop-portal 1.18+; emits Request::Response synchronously before method return to catch signal races; issues/rotates single-use restore_tokens; rejects bogus stream IDs like 0; enforces Session::Close/Closed & sender ownership)",
            ],
            "why_portal_harness_needed": (
                "xdg-desktop-portal-wlr does not implement org.freedesktop.portal.RemoteDesktop, "
                "and desktop portals require an interactive compositor confirmation dialog for "
                "RemoteDesktop authorization that cannot be clicked in headless CI."
            ),
            "known_wayland_limitations": [
                "xdg-desktop-portal intentionally does not expose cross-compositor global window listing or focus on Wayland; OSminiAI uses swaymsg when SWAYSOCK is present and returns an honest unsupported error on other compositors (with optional 'wayland-portal' target for portal-session input).",
                "On real interactive Wayland desktops (GNOME/KDE), the compositor displays its own portal permission dialog when starting a RemoteDesktop session in addition to OSminiAI's owner approval gate.",
            ],
        },
        "checks": {},
    }

    report["checks"]["binary_no_gtk_webkit"] = check_binary_no_gtk_webkit(exe)

    procs: list[subprocess.Popen] = []
    mcp: McpClient | None = None
    generic_mcp: McpClient | None = None

    try:
        # 1. Start real headless Sway compositor.
        sway_log = out_dir / "sway.log"
        sway_log_f = sway_log.open("w", encoding="utf-8")
        sway_proc = subprocess.Popen(
            ["sway", "-c", str(sway_conf)],
            env=base_env,
            stdout=sway_log_f,
            stderr=subprocess.STDOUT,
        )
        procs.append(sway_proc)

        wayland_display = None
        swaysock = None
        deadline = time.time() + 15.0
        while time.time() < deadline:
            if sway_proc.poll() is not None:
                sway_log_f.close()
                raise RuntimeError(f"sway exited early:\n{sway_log.read_text(encoding='utf-8')}")
            for item in sorted(runtime_dir.iterdir()):
                if item.name.startswith("wayland-") and not item.name.endswith(".lock"):
                    wayland_display = item.name
                elif item.name.startswith("sway-ipc.") and item.name.endswith(".sock"):
                    swaysock = str(item)
            if wayland_display and swaysock:
                probe_env = dict(base_env, WAYLAND_DISPLAY=wayland_display, SWAYSOCK=swaysock)
                p = subprocess.run(
                    ["swaymsg", "-t", "get_outputs"],
                    env=probe_env,
                    text=True,
                    capture_output=True,
                )
                if p.returncode == 0 and "HEADLESS-1" in p.stdout:
                    break
            time.sleep(0.15)
        if not wayland_display or not swaysock:
            sway_log_f.close()
            raise RuntimeError(
                f"headless sway did not create WAYLAND_DISPLAY/SWAYSOCK:\n{sway_log.read_text(encoding='utf-8')}"
            )

        wl_env = dict(base_env)
        wl_env["WAYLAND_DISPLAY"] = wayland_display
        wl_env["SWAYSOCK"] = swaysock

        # Ensure HEADLESS-1 output is 1280x800.
        subprocess.run(
            ["swaymsg", "output", "HEADLESS-1", "resolution", "1280x800"],
            env=wl_env,
            capture_output=True,
            check=False,
        )

        # 2. Compile and launch real native Wayland GUI target + forbidden Wayland terminal (foot).
        target_bin = compile_wayland_target(out_dir / "bin")
        gui_proc = subprocess.Popen(
            [str(target_bin)],
            env=dict(wl_env, SDL_VIDEODRIVER="wayland"),
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        procs.append(gui_proc)

        foot_launched = False
        if shutil.which("foot"):
            foot_proc = subprocess.Popen(
                ["foot", "--title", "Forbidden Wayland Terminal", "sh", "-c", "sleep 120"],
                env=wl_env,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            )
            procs.append(foot_proc)
            foot_launched = True

        # Wait until our native Wayland GUI window appears in Sway's tree.
        gui_ready = False
        for _ in range(60):
            if gui_proc.poll() is not None:
                err = gui_proc.stderr.read() if gui_proc.stderr else ""
                raise RuntimeError(f"wayland-target exited early: {err}")
            tree_p = subprocess.run(
                ["swaymsg", "-t", "get_tree"], env=wl_env, text=True, capture_output=True
            )
            if tree_p.returncode == 0 and "Linux Wayland Desktop Target" in tree_p.stdout:
                gui_ready = True
                break
            time.sleep(0.15)
        if not gui_ready:
            raise RuntimeError("wayland-target window did not appear in swaymsg -t get_tree")

        report["checks"]["sway_compositor_started"] = {
            "wayland_display": wayland_display,
            "swaysock": swaysock,
            "gui_target_mapped": gui_ready,
            "foot_launched": foot_launched,
            "passed": gui_ready,
        }

        # 3. Verify missing-portal plain-language errors BEFORE starting the portal service.
        p_add = host_cmd(exe, home, wl_env, "desktop-add", str(target_bin))
        if p_add.returncode != 0:
            raise RuntimeError(f"host desktop-add failed: {p_add.stderr}")

        forbidden_add = {}
        for candidate in ("/usr/bin/python3", "/bin/bash", shutil.which("foot") or ""):
            if candidate and Path(candidate).exists():
                p = host_cmd(exe, home, wl_env, "desktop-add", candidate)
                forbidden_add[candidate] = {
                    "exit_code": p.returncode,
                    "refused": p.returncode != 0,
                    "stderr": p.stderr.strip()[-200:],
                }
        report["checks"]["forbidden_desktop_add"] = forbidden_add

        host_cmd(exe, home, wl_env, "desktop", "screenshot")
        host_cmd(exe, home, wl_env, "desktop", "input")

        mcp = McpClient(exe, home, wl_env)

        # (b) Missing portal interface messages
        err_shot_np, c_shot_np = mcp.call_tool("desktop_screenshot", {})
        txt_shot_np = c_shot_np[0].get("text", "") if c_shot_np else ""
        err_in_np, c_in_np = mcp.call_tool(
            "desktop_click", {"target": "wayland-portal", "x": 100, "y": 100}
        )
        txt_in_np = c_in_np[0].get("text", "") if c_in_np else ""
        report["checks"]["missing_portal_errors"] = {
            "screenshot_error": txt_shot_np,
            "input_error": txt_in_np,
            "passed": (
                err_shot_np
                and "org.freedesktop.portal.Screenshot" in txt_shot_np
                and err_in_np
                and "org.freedesktop.portal.RemoteDesktop" in txt_in_np
            ),
        }

        # (c) Generic Wayland without SWAYSOCK -> honest unsupported message for desktop_windows
        no_sway_env = dict(wl_env)
        no_sway_env.pop("SWAYSOCK", None)
        generic_mcp = McpClient(exe, home, no_sway_env)
        w_err_nosway, w_c_nosway = generic_mcp.call_tool("desktop_windows", {})
        w_txt_nosway = w_c_nosway[0].get("text", "") if w_c_nosway else ""
        report["checks"]["generic_wayland_window_listing_honest_error"] = {
            "is_error": w_err_nosway,
            "text": w_txt_nosway,
            "passed": (
                w_err_nosway
                and "xdg-desktop-portal" in w_txt_nosway
                and "Wayland" in w_txt_nosway
            ),
        }

        # (d) Sway IPC desktop_windows -> discovers wayland-target, excludes foot
        is_err_win, c_win = mcp.call_tool("desktop_windows", {})
        if is_err_win or not c_win:
            raise AssertionError(f"Sway desktop_windows failed: {is_err_win} {c_win}")
        windows = json.loads(c_win[0]["text"])
        target_win = next(
            (w for w in windows if w.get("title") == "Linux Wayland Desktop Target"),
            None,
        )
        foot_exposed = any(
            "foot" in (w.get("exe", "").lower() + " " + w.get("class", "").lower())
            or w.get("title") == "Forbidden Wayland Terminal"
            for w in windows
        )
        report["checks"]["sway_window_listing"] = {
            "count": len(windows),
            "windows": windows,
            "found_target": target_win is not None,
            "foot_launched": foot_launched,
            "foot_excluded": not foot_exposed,
            "passed": (target_win is not None) and (not foot_exposed),
        }
        if target_win is None:
            raise AssertionError(f"target Wayland window not found in desktop_windows: {windows}")

        # 4. Start faithful org.freedesktop.portal.Desktop D-Bus harness on the session bus.
        harness_script = out_dir / "portal_harness.py"
        harness_script.write_text(PORTAL_HARNESS_PY, encoding="utf-8")
        ready_file = out_dir / "portal.ready"
        harness_log = out_dir / "portal-harness.log"
        harness_log_f = harness_log.open("w", encoding="utf-8")
        harness_proc = subprocess.Popen(
            ["python3", str(harness_script), str(out_dir), str(ready_file)],
            env=wl_env,
            stdout=harness_log_f,
            stderr=subprocess.STDOUT,
        )
        procs.append(harness_proc)

        for _ in range(50):
            if harness_proc.poll() is not None:
                harness_log_f.close()
                raise RuntimeError(
                    f"portal harness exited early:\n{harness_log.read_text(encoding='utf-8')}"
                )
            if ready_file.is_file():
                break
            time.sleep(0.1)
        if not ready_file.is_file():
            harness_log_f.close()
            raise RuntimeError(
                f"portal harness failed to become ready:\n{harness_log.read_text(encoding='utf-8')}"
            )

        # 5. Power OFF -> all desktop_* calls refused with zero portal D-Bus calls.
        host_cmd(exe, home, wl_env, "desktop", "off")
        refused_power_off = {}
        for tool_name, tool_args in [
            ("desktop_windows", {}),
            ("desktop_screenshot", {}),
            ("desktop_type", {"target": target_win["target"], "text": "blocked"}),
            ("desktop_click", {"target": target_win["target"], "x": 10, "y": 10}),
        ]:
            is_err, content = mcp.call_tool(tool_name, tool_args)
            txt = content[0].get("text", "") if content else ""
            refused_power_off[tool_name] = {
                "is_error": is_err,
                "text": txt,
                "refused": is_err and ("disabled or expired" in txt),
            }
        events_after_off = json.loads(portal_control_call("GetEvents"))
        report["checks"]["unapproved_power_off"] = {
            "tools": refused_power_off,
            "portal_events_count": len(events_after_off),
            "passed": (
                all(v["refused"] for v in refused_power_off.values())
                and len(events_after_off) == 0
            ),
        }

        # 6. Screenshot approval gating + real grim Wayland capture + temp cleanup + single-use.
        p_screen_on = host_cmd(exe, home, wl_env, "desktop", "screenshot")
        if p_screen_on.returncode != 0:
            raise RuntimeError(f"host desktop screenshot failed: {p_screen_on.stderr}")

        is_err_s1, c_s1 = mcp.call_tool("desktop_screenshot", {})
        shot_err_text = c_s1[0].get("text", "") if c_s1 else ""
        shot_req_id = extract_request_id(shot_err_text)
        events_before_shot_approve = json.loads(portal_control_call("GetEvents"))

        approve_pending(exe, home, wl_env, shot_req_id)
        is_err_s2, c_s2 = mcp.call_tool("desktop_screenshot", {})
        if is_err_s2 or not c_s2 or c_s2[0].get("type") != "image":
            raise AssertionError(f"approved Wayland desktop_screenshot failed: {is_err_s2} {c_s2}")

        png_bytes = base64.b64decode(c_s2[0]["data"])
        shot_path = out_dir / "wayland-screenshot.png"
        shot_path.write_bytes(png_bytes)
        png_info = inspect_png(png_bytes)
        png_info["mime_type"] = c_s2[0].get("mimeType")
        png_info["path"] = str(shot_path)

        events_after_shot = json.loads(portal_control_call("GetEvents"))
        shot_events = [e for e in events_after_shot if e.get("method") == "Screenshot"]
        tmp_cleaned = bool(shot_events) and not Path(shot_events[-1]["tmp_path"]).exists()

        # Single-use replay must be refused again.
        is_err_s3, c_s3 = mcp.call_tool("desktop_screenshot", {})
        txt_s3 = c_s3[0].get("text", "") if c_s3 else ""

        report["checks"]["screenshot_approval_and_real_capture"] = {
            "unapproved_refused": is_err_s1 and ("human approval required" in shot_err_text),
            "zero_portal_calls_before_approval": len(events_before_shot_approve) == 0,
            "portal_screenshot_calls": len(shot_events),
            "grim_ok": bool(shot_events and shot_events[-1].get("grim_ok")),
            "temp_file_cleaned": tmp_cleaned,
            "single_use_refused": is_err_s3 and ("human approval required" in txt_s3),
            "png": png_info,
            "passed": (
                is_err_s1
                and ("human approval required" in shot_err_text)
                and len(events_before_shot_approve) == 0
                and len(shot_events) == 1
                and shot_events[0].get("grim_ok", False)
                and tmp_cleaned
                and png_info["non_blank"]
                and png_info["mime_type"] == "image/png"
                and is_err_s3
                and ("human approval required" in txt_s3)
            ),
        }

        # 7. RemoteDesktop input with owner approval gating & session reuse across calls.
        p_in_on = host_cmd(exe, home, wl_env, "desktop", "input")
        if p_in_on.returncode != 0:
            raise RuntimeError(f"host desktop input failed: {p_in_on.stderr}")

        # Refresh target bounds/ID from desktop_windows.
        _, c_win2 = mcp.call_tool("desktop_windows", {})
        win2 = next(
            w for w in json.loads(c_win2[0]["text"]) if w.get("title") == "Linux Wayland Desktop Target"
        )
        target_id = win2["target"]
        left, top, right, bottom = win2["bounds"]
        cx = (left + right) // 2
        cy = (top + bottom) // 2

        def gated_input(client: McpClient, tool_name: str, args: dict) -> dict:
            before_ev = json.loads(portal_control_call("GetEvents"))
            err1, c1 = client.call_tool(tool_name, args)
            t1 = c1[0].get("text", "") if c1 else ""
            mid_ev = json.loads(portal_control_call("GetEvents"))
            req_id = extract_request_id(t1)
            approve_pending(exe, home, wl_env, req_id)
            err2, c2 = client.call_tool(tool_name, args)
            t2 = c2[0].get("text", "") if c2 else ""
            return {
                "unapproved_refused": err1 and ("human approval required" in t1),
                "zero_portal_calls_before_approval": len(mid_ev) == len(before_ev),
                "request_id": req_id,
                "approved_succeeded": (not err2) and ("Input submitted" in t2),
                "response": t2,
            }

        click_res = gated_input(mcp, "desktop_click", {"target": target_id, "x": cx, "y": cy})
        rclick_res = gated_input(mcp, "desktop_right_click", {"target": target_id, "x": cx, "y": cy})
        dclick_res = gated_input(mcp, "desktop_double_click", {"target": target_id, "x": cx, "y": cy})
        scroll_res = gated_input(
            mcp, "desktop_scroll", {"target": target_id, "x": cx, "y": cy, "steps": 2}
        )
        expected_text = "Hello Wayland Portal 2026!"
        type_res = gated_input(mcp, "desktop_type", {"target": target_id, "text": expected_text})
        enter_res = gated_input(mcp, "desktop_key", {"target": target_id, "key": "Enter"})
        ctrla_res = gated_input(mcp, "desktop_key", {"target": target_id, "key": "Ctrl+A"})

        events_after_inputs = json.loads(portal_control_call("GetEvents"))
        create_evs = [e for e in events_after_inputs if e.get("method") == "CreateSession"]
        select_evs = [e for e in events_after_inputs if e.get("method") == "SelectDevices"]
        sources_evs = [e for e in events_after_inputs if e.get("method") == "ScreenCast.SelectSources"]
        start_evs = [e for e in events_after_inputs if e.get("method") == "Start"]
        motion_evs = [e for e in events_after_inputs if e.get("method") == "NotifyPointerMotionAbsolute"]
        btn_evs = [e for e in events_after_inputs if e.get("method") == "NotifyPointerButton"]
        axis_evs = [e for e in events_after_inputs if e.get("method") == "NotifyPointerAxis"]
        key_evs = [e for e in events_after_inputs if e.get("method") == "NotifyKeyboardKeysym"]

        first_session = create_evs[0]["session_handle"] if create_evs else ""
        first_sender = create_evs[0]["sender"] if create_evs else ""
        first_restore_token = start_evs[0].get("issued_restore_token") if start_evs else None

        pressed_keysyms = [e["keysym"] for e in key_evs if e.get("state") == 1]
        expected_typed_syms = [ord(ch) for ch in expected_text]
        # Sequence should be: typed chars, Return (0xff0d), Control_L (0xffe3), 'a' (0x0061)
        expected_full_syms = expected_typed_syms + [0xFF0D, 0xFFE3, 0x0061]

        handshake_order = [
            e.get("method")
            for e in events_after_inputs
            if e.get("session_handle") == first_session
            and e.get("method") in ("CreateSession", "SelectDevices", "ScreenCast.SelectSources", "Start")
        ]

        all_reused_same_session = (
            len(create_evs) == 1
            and len(select_evs) == 1
            and len(sources_evs) == 1
            and len(start_evs) == 1
            and handshake_order == ["CreateSession", "SelectDevices", "ScreenCast.SelectSources", "Start"]
            and all(
                e.get("session_handle") == first_session and e.get("sender") == first_sender
                for e in (select_evs + sources_evs + start_evs + motion_evs + btn_evs + axis_evs + key_evs)
            )
        )
        select_opts = select_evs[0]["options"] if select_evs else {}
        sources_opts = sources_evs[0]["options"] if sources_evs else {}

        token_file = home / "wayland-portal-token.json"
        saved_token_after_first = (
            json.loads(token_file.read_text(encoding="utf-8")).get("restore_token")
            if token_file.is_file()
            else None
        )

        input_ops = [click_res, rclick_res, dclick_res, scroll_res, type_res, enter_res, ctrla_res]
        report["checks"]["remote_desktop_input_and_session_reuse"] = {
            "operations": {
                "click": click_res,
                "right_click": rclick_res,
                "double_click": dclick_res,
                "scroll": scroll_res,
                "type": type_res,
                "key_enter": enter_res,
                "key_ctrl_a": ctrla_res,
            },
            "handshake_order": handshake_order,
            "create_session_count": len(create_evs),
            "select_devices_options": select_opts,
            "select_sources_options": sources_opts,
            "start_count": len(start_evs),
            "restore_token_saved_on_disk": bool(first_restore_token) and saved_token_after_first == first_restore_token,
            "reused_single_session_and_sender": all_reused_same_session,
            "motion_abs_count": len(motion_evs),
            "motion_stream_ids": sorted({e["stream"] for e in motion_evs}),
            "pointer_buttons_pressed": [e["button"] for e in btn_evs if e.get("state") == 1],
            "axis_deltas": [e["dy"] for e in axis_evs],
            "pressed_keysyms_match": pressed_keysyms == expected_full_syms,
            "passed": (
                all(
                    r["unapproved_refused"]
                    and r["zero_portal_calls_before_approval"]
                    and r["approved_succeeded"]
                    for r in input_ops
                )
                and all_reused_same_session
                and select_opts.get("types") == 3
                and select_opts.get("persist_mode") == 2
                and sources_opts.get("types") == 1
                and sources_opts.get("multiple") is False
                and sources_opts.get("cursor_mode") == 2
                and "persist_mode" not in sources_opts
                and "restore_token" not in sources_opts
                and bool(first_restore_token)
                and saved_token_after_first == first_restore_token
                and len(motion_evs) >= 4
                and all(e["stream"] == 101 and e["x"] == cx and e["y"] == cy for e in motion_evs)
                and [e["button"] for e in btn_evs if e.get("state") == 1] == [272, 273, 272, 272]
                and axis_evs == [e for e in axis_evs if e["dy"] == -30.0]
                and len(axis_evs) == 1
                and pressed_keysyms == expected_full_syms
            ),
        }

        # 8. Session recreation after portal emits Session::Closed + restore_token replay & rotation.
        portal_control_call("ForceCloseSessions")
        tab_res = gated_input(mcp, "desktop_key", {"target": target_id, "key": "Tab"})
        events_after_recreate = json.loads(portal_control_call("GetEvents"))
        create_evs2 = [e for e in events_after_recreate if e.get("method") == "CreateSession"]
        select_evs2 = [e for e in events_after_recreate if e.get("method") == "SelectDevices"]
        sources_evs2 = [e for e in events_after_recreate if e.get("method") == "ScreenCast.SelectSources"]
        start_evs2 = [e for e in events_after_recreate if e.get("method") == "Start"]
        key_evs2 = [e for e in events_after_recreate if e.get("method") == "NotifyKeyboardKeysym"]
        second_session = create_evs2[1]["session_handle"] if len(create_evs2) >= 2 else ""
        second_select_ev = select_evs2[1] if len(select_evs2) >= 2 else {}
        second_restore_token = start_evs2[1].get("issued_restore_token") if len(start_evs2) >= 2 else None
        saved_token_after_second = (
            json.loads(token_file.read_text(encoding="utf-8")).get("restore_token")
            if token_file.is_file()
            else None
        )
        tab_on_second = any(
            e.get("session_handle") == second_session and e.get("keysym") == 0xFF09 and e.get("state") == 1
            for e in key_evs2
        )
        report["checks"]["session_recreation_after_close"] = {
            "tab_result": tab_res,
            "create_session_count": len(create_evs2),
            "select_sources_count": len(sources_evs2),
            "new_session_different": bool(second_session) and second_session != first_session,
            "replayed_previous_restore_token": (
                second_select_ev.get("options", {}).get("restore_token") == first_restore_token
                and bool(second_select_ev.get("restored"))
            ),
            "rotated_restore_token_saved": (
                bool(second_restore_token)
                and second_restore_token != first_restore_token
                and saved_token_after_second == second_restore_token
            ),
            "tab_delivered_on_new_session": tab_on_second,
            "passed": (
                tab_res["unapproved_refused"]
                and tab_res["approved_succeeded"]
                and len(create_evs2) == 2
                and len(sources_evs2) == 2
                and bool(second_session)
                and second_session != first_session
                and second_select_ev.get("options", {}).get("restore_token") == first_restore_token
                and bool(second_select_ev.get("restored"))
                and bool(second_restore_token)
                and second_restore_token != first_restore_token
                and saved_token_after_second == second_restore_token
                and tab_on_second
            ),
        }

        # 9. Generic non-Sway Wayland input via explicit "wayland-portal" target.
        portal_click_res = gated_input(
            generic_mcp,
            "desktop_click",
            {"target": "wayland-portal", "x": 300, "y": 200},
        )
        report["checks"]["generic_wayland_portal_target_input"] = {
            "click": portal_click_res,
            "passed": (
                portal_click_res["unapproved_refused"]
                and portal_click_res["zero_portal_calls_before_approval"]
                and portal_click_res["approved_succeeded"]
            ),
        }

        # 10. Power OFF revokes leases immediately and closes cached portal session cleanly.
        p_off = host_cmd(exe, home, wl_env, "desktop", "off")
        off_err_w, off_c_w = mcp.call_tool("desktop_windows", {})
        off_txt_w = off_c_w[0].get("text", "") if off_c_w else ""
        off_err_s, off_c_s = mcp.call_tool("desktop_screenshot", {})
        off_txt_s = off_c_s[0].get("text", "") if off_c_s else ""
        events_after_off2 = json.loads(portal_control_call("GetEvents"))
        client_closed_session = any(
            e.get("method") == "Session.Close" and e.get("session_handle") == second_session
            for e in events_after_off2
        )
        report["checks"]["power_off_revocation"] = {
            "off_exit": p_off.returncode,
            "windows_refused": off_err_w and ("disabled or expired" in off_txt_w),
            "screenshot_refused": off_err_s and ("disabled or expired" in off_txt_s),
            "cached_session_closed_cleanly": client_closed_session,
            "passed": (
                p_off.returncode == 0
                and off_err_w
                and ("disabled or expired" in off_txt_w)
                and off_err_s
                and ("disabled or expired" in off_txt_s)
                and client_closed_session
            ),
        }

        # 11. Negative spec-strictness check: prove mock portal rejects Start without
        # ScreenCast.SelectSources and rejects persist_mode on ScreenCast.SelectSources.
        import dbus as _dbus

        _bus = _dbus.SessionBus()
        _proxy = _bus.get_object("org.freedesktop.portal.Desktop", "/org/freedesktop/portal/desktop")
        _rd = _dbus.Interface(_proxy, "org.freedesktop.portal.RemoteDesktop")
        _sc = _dbus.Interface(_proxy, "org.freedesktop.portal.ScreenCast")
        _st = _bus.get_unique_name().lstrip(":").replace(".", "_")
        _sess_tok = "neg_check_sess"
        _sess_path = f"/org/freedesktop/portal/desktop/session/{_st}/{_sess_tok}"
        _rd.CreateSession({
            "handle_token": "neg_create",
            "session_handle_token": _sess_tok,
        })
        _rd.SelectDevices(_dbus.ObjectPath(_sess_path), {
            "handle_token": "neg_seldev",
            "types": _dbus.UInt32(3),
            "persist_mode": _dbus.UInt32(2),
        })
        start_without_sources_rejected = False
        try:
            _rd.Start(_dbus.ObjectPath(_sess_path), "", {"handle_token": "neg_start"})
        except _dbus.exceptions.DBusException as exc:
            start_without_sources_rejected = "SelectSources" in str(exc)

        persist_on_screencast_rejected = False
        try:
            _sc.SelectSources(_dbus.ObjectPath(_sess_path), {
                "handle_token": "neg_selsrc",
                "types": _dbus.UInt32(1),
                "multiple": _dbus.Boolean(False),
                "persist_mode": _dbus.UInt32(2),
            })
        except _dbus.exceptions.DBusException as exc:
            persist_on_screencast_rejected = "cannot persist" in str(exc)

        try:
            _dbus.Interface(
                _bus.get_object("org.freedesktop.portal.Desktop", _sess_path),
                "org.freedesktop.portal.Session",
            ).Close()
        except Exception:
            pass

        report["checks"]["mock_portal_spec_strictness"] = {
            "start_without_select_sources_rejected": start_without_sources_rejected,
            "persist_mode_on_screencast_select_sources_rejected": persist_on_screencast_rejected,
            "passed": start_without_sources_rejected and persist_on_screencast_rejected,
        }

        report["portal_event_count"] = len(json.loads(portal_control_call("GetEvents")))

    finally:
        if generic_mcp is not None:
            generic_mcp.close()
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

    required_checks = [
        "binary_no_gtk_webkit",
        "sway_compositor_started",
        "missing_portal_errors",
        "generic_wayland_window_listing_honest_error",
        "sway_window_listing",
        "unapproved_power_off",
        "screenshot_approval_and_real_capture",
        "remote_desktop_input_and_session_reuse",
        "session_recreation_after_close",
        "generic_wayland_portal_target_input",
        "power_off_revocation",
        "mock_portal_spec_strictness",
    ]
    all_passed = (
        all(report["checks"].get(k, {}).get("passed", False) for k in required_checks)
        and bool(report["checks"].get("forbidden_desktop_add"))
        and all(v["refused"] for v in report["checks"].get("forbidden_desktop_add", {}).values())
    )
    report["all_passed"] = all_passed

    report_path = out_dir / "linux-wayland-desktop-control-report.json"
    report_path.write_text(json.dumps(report, indent=2), encoding="utf-8")
    print(json.dumps(report, indent=2))
    sys.exit(0 if all_passed else 1)


if __name__ == "__main__":
    main()
