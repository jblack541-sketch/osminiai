#!/usr/bin/env python3
"""End-to-end Linux desktop verification harness for osminiai-desktop.

Runs under Xvfb + openbox + dbus-run-session and proves:
  1. Native main dashboard window opens and renders non-blank content (desktop-window.png).
  2. Floating Desktop Mini window renders as a separate always-on-top window (desktop-mini.png).
  3. StatusNotifierItem registers on org.kde.StatusNotifierWatcher and menu/SNI actions
     (Toggle Mini, SecondaryActivate, Activate / Open Dashboard, Quit) work end-to-end.
"""

import argparse
import json
import os
import platform
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import urllib.request
from pathlib import Path

from PIL import Image, ImageStat


def run_watcher_service(ready_file: str) -> int:
    import dbus
    import dbus.mainloop.glib
    import dbus.service
    from gi.repository import GLib

    dbus.mainloop.glib.DBusGMainLoop(set_as_default=True)
    bus = dbus.SessionBus()

    watcher_name = dbus.service.BusName("org.kde.StatusNotifierWatcher", bus)
    host_name = dbus.service.BusName(f"org.kde.StatusNotifierHost-{os.getpid()}", bus)

    class StatusNotifierWatcher(dbus.service.Object):
        def __init__(self, conn):
            super().__init__(conn, "/StatusNotifierWatcher")
            self._items = []
            self._hosts = [f"org.kde.StatusNotifierHost-{os.getpid()}"]

        @dbus.service.method(
            "org.kde.StatusNotifierWatcher",
            in_signature="s",
            out_signature="",
            sender_keyword="sender",
        )
        def RegisterStatusNotifierItem(self, service, sender=None):
            item = str(service)
            if item.startswith("/") and sender:
                item = f"{sender}{item}"
            if item not in self._items:
                self._items.append(item)
                self.StatusNotifierItemRegistered(item)

        @dbus.service.method(
            "org.kde.StatusNotifierWatcher",
            in_signature="s",
            out_signature="",
        )
        def RegisterStatusNotifierHost(self, service):
            host = str(service)
            if host not in self._hosts:
                self._hosts.append(host)
                self.StatusNotifierHostRegistered()

        @dbus.service.signal("org.kde.StatusNotifierWatcher", signature="s")
        def StatusNotifierItemRegistered(self, service):
            pass

        @dbus.service.signal("org.kde.StatusNotifierWatcher", signature="s")
        def StatusNotifierItemUnregistered(self, service):
            pass

        @dbus.service.signal("org.kde.StatusNotifierWatcher", signature="")
        def StatusNotifierHostRegistered(self):
            pass

        @dbus.service.method(
            "org.freedesktop.DBus.Properties",
            in_signature="ss",
            out_signature="v",
        )
        def Get(self, interface, prop):
            if interface != "org.kde.StatusNotifierWatcher":
                raise dbus.exceptions.DBusException(f"Unknown interface {interface}")
            if prop == "RegisteredStatusNotifierItems":
                return dbus.Array(self._items, signature="s")
            if prop == "IsStatusNotifierHostRegistered":
                return dbus.Boolean(len(self._hosts) > 0)
            if prop == "ProtocolVersion":
                return dbus.Int32(0)
            raise dbus.exceptions.DBusException(f"Unknown property {prop}")

        @dbus.service.method(
            "org.freedesktop.DBus.Properties",
            in_signature="s",
            out_signature="a{sv}",
        )
        def GetAll(self, interface):
            if interface != "org.kde.StatusNotifierWatcher":
                raise dbus.exceptions.DBusException(f"Unknown interface {interface}")
            return dbus.Dictionary(
                {
                    "RegisteredStatusNotifierItems": dbus.Array(self._items, signature="s"),
                    "IsStatusNotifierHostRegistered": dbus.Boolean(len(self._hosts) > 0),
                    "ProtocolVersion": dbus.Int32(0),
                },
                signature="sv",
            )

    _watcher = StatusNotifierWatcher(bus)
    _keepalive = (watcher_name, host_name, _watcher)
    Path(ready_file).write_text(json.dumps({"pid": os.getpid(), "ok": True}), encoding="utf-8")

    loop = GLib.MainLoop()

    def _stop(*_args):
        loop.quit()

    signal.signal(signal.SIGTERM, _stop)
    signal.signal(signal.SIGINT, _stop)
    loop.run()
    del _keepalive
    return 0


def run_cmd(cmd, check=False, timeout=10):
    return subprocess.run(
        cmd,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        check=check,
        timeout=timeout,
    )


def wait_for(predicate, timeout=30.0, interval=0.25, label="condition"):
    deadline = time.monotonic() + timeout
    last_err = None
    while time.monotonic() < deadline:
        try:
            val = predicate()
            if val:
                return val
        except Exception as exc:
            last_err = exc
        time.sleep(interval)
    raise RuntimeError(f"Timed out waiting for {label} (last_err={last_err})")


def find_windows_by_title(exact_title: str):
    res = run_cmd(["xdotool", "search", "--onlyvisible", "--name", f"^{exact_title}$"])
    if res.returncode != 0:
        return []
    ids = []
    for line in res.stdout.splitlines():
        line = line.strip()
        if not line:
            continue
        name_res = run_cmd(["xdotool", "getwindowname", line])
        if name_res.returncode == 0 and name_res.stdout.strip() == exact_title:
            ids.append(line)
    return ids


def window_geometry(win_id: str):
    res = run_cmd(["xwininfo", "-id", win_id], check=True)
    geom = {}
    for line in res.stdout.splitlines():
        line = line.strip()
        if line.startswith("Absolute upper-left X:"):
            geom["x"] = int(line.split(":", 1)[1].strip())
        elif line.startswith("Absolute upper-left Y:"):
            geom["y"] = int(line.split(":", 1)[1].strip())
        elif line.startswith("Width:"):
            geom["width"] = int(line.split(":", 1)[1].strip())
        elif line.startswith("Height:"):
            geom["height"] = int(line.split(":", 1)[1].strip())
    return geom


def window_wm_states(win_id: str):
    res = run_cmd(["xprop", "-id", win_id, "_NET_WM_STATE"])
    if res.returncode != 0:
        return []
    if "=" not in res.stdout:
        return []
    rhs = res.stdout.split("=", 1)[1]
    return [tok.strip() for tok in rhs.split(",") if tok.strip()]


def screen_dimensions():
    res = run_cmd(["xwininfo", "-root"], check=True)
    w = h = 0
    for line in res.stdout.splitlines():
        line = line.strip()
        if line.startswith("Width:"):
            w = int(line.split(":", 1)[1].strip())
        elif line.startswith("Height:"):
            h = int(line.split(":", 1)[1].strip())
    return w, h


def move_and_focus_window(win_id: str, x: int, y: int):
    run_cmd(["xdotool", "windowmove", win_id, str(x), str(y)], check=True)
    run_cmd(["xdotool", "windowraise", win_id], check=False)
    run_cmd(["xdotool", "windowactivate", win_id], check=False)
    time.sleep(0.3)


def capture_root_and_crop(geom: dict, out_path: Path, kind: str = "main_window"):
    with tempfile.NamedTemporaryFile(suffix=".png", delete=False) as tmp:
        raw_path = Path(tmp.name)
    try:
        run_cmd(["scrot", "-o", str(raw_path)], check=True)
        img = Image.open(raw_path).convert("RGB")
        sw, sh = img.size
        left = max(0, min(sw - 1, geom["x"]))
        top = max(0, min(sh - 1, geom["y"]))
        right = max(left + 1, min(sw, geom["x"] + geom["width"]))
        bottom = max(top + 1, min(sh, geom["y"] + geom["height"]))
        cropped = img.crop((left, top, right, bottom))
        cropped.save(out_path)
        return analyze_image(cropped, kind=kind)
    finally:
        raw_path.unlink(missing_ok=True)


def analyze_image(img: Image.Image, kind: str = "main_window") -> dict:
    stat = ImageStat.Stat(img)
    stddev = [round(v, 2) for v in stat.stddev]
    mean = [round(v, 2) for v in stat.mean]
    mean_luma = round(sum(mean) / 3.0, 2)

    # Analyze an inset interior crop without resizing so 1-2px window borders and
    # interpolation artifacts can never mask a solid black/white/blank canvas.
    margin_x = min(12, max(0, img.width // 10))
    margin_y = min(12, max(0, img.height // 10))
    interior = img.crop(
        (margin_x, margin_y, max(margin_x + 1, img.width - margin_x), max(margin_y + 1, img.height - margin_y))
    )
    int_stat = ImageStat.Stat(interior)
    int_stddev = [round(v, 2) for v in int_stat.stddev]
    int_mean = [round(v, 2) for v in int_stat.mean]
    int_mean_luma = round(sum(int_mean) / 3.0, 2)
    int_max_stddev = max(int_stddev)

    total_pixels = max(1, interior.width * interior.height)
    colors = interior.getcolors(maxcolors=max(65536, total_pixels))
    if colors is not None:
        unique_colors = len(colors)
        dominant_count, dominant_rgb = max(colors, key=lambda pair: pair[0])
        dominant_ratio = round(dominant_count / total_pixels, 4)
        dominant_color = list(dominant_rgb)
    else:
        unique_colors = total_pixels
        dominant_ratio = 0.0
        dominant_color = []

    blank_reasons = []
    if dominant_ratio > 0.90:
        blank_reasons.append(
            f"single solid color {dominant_color} covers {dominant_ratio * 100:.1f}% of interior (>90%)"
        )
    if mean_luma < 5.0 or int_mean_luma < 5.0:
        blank_reasons.append(
            f"near-black canvas (mean_luma={mean_luma}, interior_mean_luma={int_mean_luma})"
        )
    if mean_luma > 250.0 or int_mean_luma > 250.0:
        blank_reasons.append(
            f"near-white canvas (mean_luma={mean_luma}, interior_mean_luma={int_mean_luma})"
        )
    if int_max_stddev < 8.0:
        blank_reasons.append(f"low interior variance (interior_max_stddev={int_max_stddev})")

    if kind == "main_window":
        if unique_colors < 200:
            blank_reasons.append(f"main_window unique_colors={unique_colors} (<200)")
        if img.width < 1000 or img.height < 650:
            blank_reasons.append(f"main_window clipped/undersized ({img.width}x{img.height})")
    elif kind == "desktop_mini":
        if unique_colors < 100:
            blank_reasons.append(f"desktop_mini unique_colors={unique_colors} (<100)")

    return {
        "width": img.width,
        "height": img.height,
        "mean_rgb": mean,
        "mean_luma": mean_luma,
        "stddev_rgb": stddev,
        "max_stddev": max(stddev),
        "interior_mean_rgb": int_mean,
        "interior_mean_luma": int_mean_luma,
        "interior_stddev_rgb": int_stddev,
        "interior_max_stddev": int_max_stddev,
        "unique_colors": unique_colors,
        "dominant_color_rgb": dominant_color,
        "dominant_color_ratio": dominant_ratio,
        "blank_reasons": blank_reasons,
        "non_blank": len(blank_reasons) == 0,
    }


def read_state(path: Path):
    if not path.is_file():
        return None
    try:
        return json.loads(path.read_text(encoding="utf-8"))
    except Exception:
        return None


def extract_menu_labels(layout):
    labels = {}
    _root_id, _root_props, children = layout
    for child in children:
        cid, cprops, _grand = child
        label = str(cprops.get("label", "")) if "label" in cprops else ""
        item_type = str(cprops.get("type", "")) if "type" in cprops else ""
        labels[int(cid)] = {"label": label, "type": item_type}
    return labels


def default_arch_label() -> str:
    machine = platform.machine().lower()
    if machine in ("aarch64", "arm64"):
        return "arm64"
    if machine in ("x86_64", "amd64"):
        return "x86_64"
    return machine or "unknown"


def verify_headless_fallback(
    cli_bin: Path,
    work_dir: Path,
    label: str,
    unset_keys: list[str],
    env_overrides: dict[str, str],
    expected_snippets: list[str],
) -> dict:
    home_dir = work_dir / f"fallback-home-{label}"
    home_dir.mkdir(parents=True, exist_ok=True)
    stdout_path = work_dir / f"fallback-{label}.stdout.log"
    stderr_path = work_dir / f"fallback-{label}.stderr.log"

    env = os.environ.copy()
    for key in unset_keys:
        env.pop(key, None)
    env["OSMINIAI_HOME"] = str(home_dir)
    env["OSMINIAI_USER_DIR"] = str(home_dir / "user")
    env["OSMINIAI_AUTOSTART_FREE_STACK"] = "0"
    env["OSMINIAI_NO_UPDATE"] = "1"
    env["OSMINIAI_NO_MINI"] = "1"
    env["OSMINIAI_TTS"] = "off"
    env.update(env_overrides)

    with open(stdout_path, "w", encoding="utf-8") as out_fh, open(
        stderr_path, "w", encoding="utf-8"
    ) as err_fh:
        proc = subprocess.Popen(
            [str(cli_bin)],
            env=env,
            stdout=out_fh,
            stderr=err_fh,
        )
        try:
            def _ready():
                if proc.poll() is not None:
                    err_txt = stderr_path.read_text(encoding="utf-8", errors="replace")
                    out_txt = stdout_path.read_text(encoding="utf-8", errors="replace")
                    raise RuntimeError(
                        f"osminiai exited early during {label} fallback (rc={proc.returncode})\n"
                        f"stdout:\n{out_txt}\nstderr:\n{err_txt}"
                    )
                out_txt = stdout_path.read_text(encoding="utf-8", errors="replace")
                err_txt = stderr_path.read_text(encoding="utf-8", errors="replace")
                match = re.search(r"OSminiAI dashboard:\s*(http://127\.0\.0\.1:\d+/ui)", out_txt)
                if match and "Desktop window unavailable" in err_txt:
                    return match.group(1), err_txt
                return None

            dashboard_ui_url, err_txt = wait_for(
                _ready,
                timeout=25.0,
                interval=0.2,
                label=f"headless fallback ({label})",
            )
            for snippet in expected_snippets:
                assert snippet in err_txt, (
                    f"Expected {snippet!r} in fallback stderr for {label}, got:\n{err_txt}"
                )
            base_url = dashboard_ui_url.rsplit("/ui", 1)[0]
            with urllib.request.urlopen(f"{base_url}/health", timeout=5) as resp:
                health = json.loads(resp.read().decode("utf-8"))
                assert health.get("ok") is True, f"unexpected fallback health: {health}"

            fallback_line = next(
                (line.strip() for line in err_txt.splitlines() if "Desktop window unavailable" in line),
                "",
            )
            return {
                "ok": True,
                "dashboard_url": dashboard_ui_url,
                "message": fallback_line,
            }
        finally:
            if proc.poll() is None:
                proc.terminate()
                try:
                    proc.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait(timeout=5)


def run_suite(args) -> int:
    import dbus

    arch = args.arch or default_arch_label()
    out_dir = Path(args.out_dir).resolve()
    out_dir.mkdir(parents=True, exist_ok=True)
    desktop_bin = Path(args.desktop_bin).resolve()
    cli_bin = Path(args.cli_bin).resolve()
    if not desktop_bin.is_file():
        raise FileNotFoundError(f"Missing desktop binary: {desktop_bin}")
    if not cli_bin.is_file():
        raise FileNotFoundError(f"Missing CLI binary: {cli_bin}")

    tmp_dir = Path(tempfile.mkdtemp(prefix="osminiai-linux-desktop-"))
    home_dir = tmp_dir / "home"
    home_dir.mkdir(parents=True, exist_ok=True)
    state_file = tmp_dir / "desktop-state.json"
    watcher_ready = tmp_dir / "watcher-ready.json"
    desktop_log = out_dir / f"osminiai-desktop-{arch}.log"

    procs = []
    report = {
        "ok": False,
        "arch": arch,
        "machine": platform.machine(),
        "desktop_bin": str(desktop_bin),
        "cli_bin": str(cli_bin),
        "checks": {},
    }

    try:
        # 0. Verify osminiai binary has zero GTK / WebKitGTK shared-library dependencies.
        ldd_res = run_cmd(["ldd", str(cli_bin)], check=True)
        ldd_lines = [line.strip() for line in ldd_res.stdout.splitlines() if line.strip()]
        forbidden_ldd = [
            line for line in ldd_lines
            if "webkit2gtk" in line.lower() or "libgtk" in line.lower()
        ]
        assert not forbidden_ldd, (
            f"osminiai binary must not link GTK/WebKitGTK, found in ldd: {forbidden_ldd}"
        )
        needed_entries = []
        if shutil.which("readelf"):
            re_res = run_cmd(["readelf", "-d", str(cli_bin)], check=True)
            needed_entries = [
                line.strip() for line in re_res.stdout.splitlines() if "(NEEDED)" in line
            ]
            forbidden_needed = [
                line for line in needed_entries
                if "webkit2gtk" in line.lower() or "libgtk" in line.lower()
            ]
            assert not forbidden_needed, (
                f"osminiai binary must have zero GTK/WebKitGTK DT_NEEDED entries, found: {forbidden_needed}"
            )
        report["checks"]["cli_no_gtk_webkit_dependency"] = {
            "ok": True,
            "ldd_count": len(ldd_lines),
            "needed_entries": needed_entries,
        }
        # 1. Start Openbox window manager on the Xvfb display.
        wm_proc = subprocess.Popen(
            ["openbox"],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        procs.append(wm_proc)
        wait_for(
            lambda: "_NET_SUPPORTING_WM_CHECK(WINDOW)" in run_cmd(["xprop", "-root", "_NET_SUPPORTING_WM_CHECK"]).stdout,
            timeout=15.0,
            label="openbox window manager",
        )

        # 2. Start real Python StatusNotifierWatcher/Host D-Bus mock on session bus.
        watcher_proc = subprocess.Popen(
            [sys.executable, __file__, "--watcher-only", "--watcher-ready", str(watcher_ready)],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        procs.append(watcher_proc)
        wait_for(lambda: watcher_ready.is_file(), timeout=15.0, label="StatusNotifierWatcher mock")

        # 3. Verify osminiai setup --shortcut uses osminiai-desktop when beside osminiai.
        setup_stage = tmp_dir / "setup-stage"
        setup_stage.mkdir(parents=True, exist_ok=True)
        staged_cli = setup_stage / "osminiai"
        staged_desktop = setup_stage / "osminiai-desktop"
        shutil.copy2(cli_bin, staged_cli)
        shutil.copy2(desktop_bin, staged_desktop)
        staged_cli.chmod(0o755)
        staged_desktop.chmod(0o755)
        fake_user_home = tmp_dir / "user-home"
        (fake_user_home / "Desktop").mkdir(parents=True, exist_ok=True)
        setup_env = os.environ.copy()
        setup_env["HOME"] = str(fake_user_home)
        setup_env["XDG_DATA_HOME"] = str(fake_user_home / ".local" / "share")
        setup_env["XDG_CONFIG_HOME"] = str(fake_user_home / ".config")
        setup_res = subprocess.run(
            [str(staged_cli), "--home", str(home_dir), "setup", "--shortcut", "--autostart", "--json"],
            env=setup_env,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            check=True,
            timeout=30,
        )
        setup_json = json.loads(setup_res.stdout.strip())
        desktop_entry_text = Path(setup_json["start_menu_path"]).read_text(encoding="utf-8")
        assert "osminiai-desktop" in desktop_entry_text, (
            f"Expected .desktop Exec to reference osminiai-desktop, got:\n{desktop_entry_text}"
        )
        report["checks"]["setup_desktop_entry"] = {
            "ok": True,
            "start_menu_path": setup_json["start_menu_path"],
            "autostart_path": setup_json["autostart_path"],
        }

        # 4. Launch osminiai-desktop. Leave WEBKIT_DISABLE_* unset so we prove
        # osminiai-desktop auto-configures WebKitGTK safely under Xvfb/software GL.
        env = os.environ.copy()
        env.pop("WEBKIT_DISABLE_DMABUF_RENDERER", None)
        env.pop("WEBKIT_DISABLE_COMPOSITING_MODE", None)
        env["OSMINIAI_AUTOSTART_FREE_STACK"] = "0"
        env["OSMINIAI_DESKTOP_STATE_FILE"] = str(state_file)
        env["LIBGL_ALWAYS_SOFTWARE"] = "1"
        env["GDK_BACKEND"] = "x11"

        log_fh = open(desktop_log, "w", encoding="utf-8")
        app_proc = subprocess.Popen(
            [
                str(desktop_bin),
                "--home",
                str(home_dir),
                "--no-update-check",
                "--state-file",
                str(state_file),
            ],
            env=env,
            stdout=log_fh,
            stderr=subprocess.STDOUT,
        )
        procs.append(app_proc)

        state = wait_for(
            lambda: (s := read_state(state_file))
            and s.get("tray_registered")
            and s.get("dashboard_loaded")
            and s,
            timeout=45.0,
            label="osminiai-desktop boot, SNI tray registration, and dashboard load",
        )
        assert state.get("webkit_disable_dmabuf_renderer") == "1", (
            f"Expected osminiai-desktop to auto-set WEBKIT_DISABLE_DMABUF_RENDERER=1, got {state}"
        )
        assert state.get("webkit_disable_compositing_mode") == "1", (
            f"Expected osminiai-desktop to auto-set WEBKIT_DISABLE_COMPOSITING_MODE=1 under software GL, got {state}"
        )
        dashboard_url = state["dashboard_url"]
        tray_service = state["tray_service"]

        # Verify local dashboard server answers HTTP /health and /.
        with urllib.request.urlopen(f"{dashboard_url}health", timeout=5) as resp:
            health = json.loads(resp.read().decode("utf-8"))
            assert health.get("ok") is True, f"unexpected health: {health}"
        with urllib.request.urlopen(dashboard_url, timeout=5) as resp:
            html = resp.read().decode("utf-8")
            assert "OSminiAI" in html, "dashboard HTML missing OSminiAI"
        report["checks"]["dashboard_http"] = {
            "ok": True,
            "url": dashboard_url,
            "dashboard_loaded": True,
            "webkit_disable_dmabuf_renderer": state.get("webkit_disable_dmabuf_renderer"),
            "webkit_disable_compositing_mode": state.get("webkit_disable_compositing_mode"),
        }

        # 5. Locate both main dashboard window and floating Desktop Mini window.
        screen_w, screen_h = screen_dimensions()
        assert screen_w >= 1400 and screen_h >= 900, (
            f"Xvfb screen {screen_w}x{screen_h} is too small to capture the full 1180x780 main window"
        )
        main_win = wait_for(
            lambda: (ids := find_windows_by_title("OSminiAI")) and ids[0],
            timeout=25.0,
            label="main OSminiAI window",
        )
        mini_win = wait_for(
            lambda: (ids := find_windows_by_title("OSminiAI Mini")) and ids[0],
            timeout=25.0,
            label="floating OSminiAI Mini window",
        )
        assert main_win != mini_win, "Main window and Mini window must be separate X11 windows"

        initial_main_geom = window_geometry(main_win)
        mini_geom = window_geometry(mini_win)
        mini_states = window_wm_states(mini_win)
        assert initial_main_geom["width"] >= 1100 and initial_main_geom["height"] >= 700, (
            f"unexpected main geom: {initial_main_geom}"
        )
        assert (
            initial_main_geom["x"] + initial_main_geom["width"] <= screen_w
            and initial_main_geom["y"] + initial_main_geom["height"] <= screen_h
        ), (
            f"Initial centered main window is clipped off {screen_w}x{screen_h} screen: {initial_main_geom}"
        )
        assert mini_geom["width"] >= 200 and mini_geom["height"] >= 200, f"unexpected mini geom: {mini_geom}"
        assert "_NET_WM_STATE_ABOVE" in mini_states, f"Mini window is not always-on-top: {mini_states}"

        # 6. Capture floating Desktop Mini FIRST (desktop-mini-<arch>.png) and verify non-blank content.
        mini_shot = out_dir / f"desktop-mini-{arch}.png"
        last_mini_stats = {}

        def _capture_mini():
            nonlocal last_mini_stats
            st = capture_root_and_crop(mini_geom, mini_shot, kind="desktop_mini")
            last_mini_stats = st
            return st if st["non_blank"] else None

        try:
            mini_stats = wait_for(
                _capture_mini,
                timeout=20.0,
                interval=0.5,
                label="non-blank floating Desktop Mini render",
            )
        except RuntimeError as exc:
            raise RuntimeError(f"{exc}; last_mini_stats={json.dumps(last_mini_stats)}") from exc
        report["checks"]["desktop_mini"] = {
            "ok": True,
            "window_id": mini_win,
            "geometry": mini_geom,
            "wm_states": mini_states,
            "screenshot": str(mini_shot),
            "image_stats": mini_stats,
        }

        # 7. Connect to StatusNotifierWatcher, verify SNI + DBusMenu, and HIDE Mini BEFORE capturing
        # the main dashboard window so Mini can NEVER sit on top of and mask a blank main window.
        bus = dbus.SessionBus()
        watcher_obj = bus.get_object("org.kde.StatusNotifierWatcher", "/StatusNotifierWatcher")
        watcher_props = dbus.Interface(watcher_obj, "org.freedesktop.DBus.Properties")
        registered = [
            str(x)
            for x in watcher_props.Get(
                "org.kde.StatusNotifierWatcher", "RegisteredStatusNotifierItems"
            )
        ]
        assert tray_service in registered, (
            f"Tray service {tray_service} not in RegisteredStatusNotifierItems={registered}"
        )

        sni_obj = bus.get_object(tray_service, "/StatusNotifierItem")
        sni_props = dbus.Interface(sni_obj, "org.freedesktop.DBus.Properties")
        sni_iface = dbus.Interface(sni_obj, "org.kde.StatusNotifierItem")
        sni_id = str(sni_props.Get("org.kde.StatusNotifierItem", "Id"))
        sni_title = str(sni_props.Get("org.kde.StatusNotifierItem", "Title"))
        sni_status = str(sni_props.Get("org.kde.StatusNotifierItem", "Status"))
        sni_menu_path = str(sni_props.Get("org.kde.StatusNotifierItem", "Menu"))
        sni_pixmap = sni_props.Get("org.kde.StatusNotifierItem", "IconPixmap")
        assert sni_id == "osminiai-desktop", f"unexpected SNI Id: {sni_id}"
        assert sni_title == "OSminiAI", f"unexpected SNI Title: {sni_title}"
        assert sni_status == "Active", f"unexpected SNI Status: {sni_status}"
        assert sni_menu_path == "/MenuBar", f"unexpected SNI Menu: {sni_menu_path}"
        assert len(sni_pixmap) >= 1, "expected non-empty IconPixmap"
        pw, ph, pbytes = sni_pixmap[0]
        assert int(pw) > 0 and int(ph) > 0 and len(pbytes) == int(pw) * int(ph) * 4

        menu_obj = bus.get_object(tray_service, sni_menu_path)
        menu_iface = dbus.Interface(menu_obj, "com.canonical.dbusmenu")
        rev0, layout0 = menu_iface.GetLayout(
            dbus.Int32(0), dbus.Int32(-1), dbus.Array([], signature="s")
        )
        labels0 = extract_menu_labels(layout0)
        assert labels0[1]["label"] == "Open Dashboard", f"unexpected menu item 1: {labels0}"
        assert labels0[2]["label"] == "Hide Mini", f"unexpected menu item 2: {labels0}"
        assert labels0[4]["label"] == "Quit OSminiAI", f"unexpected menu item 4: {labels0}"

        # Action A: Toggle Mini via DBusMenu Event (Hide Mini).
        menu_iface.Event(dbus.Int32(2), "clicked", dbus.String(""), dbus.UInt32(0))
        state_hidden = wait_for(
            lambda: (s := read_state(state_file)) and s.get("mini_visible") is False and s,
            timeout=10.0,
            label="Toggle Mini -> hide",
        )
        wait_for(
            lambda: len(find_windows_by_title("OSminiAI Mini")) == 0,
            timeout=10.0,
            label="Mini window hidden in X11",
        )
        rev1, layout1 = menu_iface.GetLayout(
            dbus.Int32(0), dbus.Int32(-1), dbus.Array([], signature="s")
        )
        labels1 = extract_menu_labels(layout1)
        assert int(rev1) > int(rev0), f"expected revision increment: {rev0} -> {rev1}"
        assert labels1[2]["label"] == "Show Mini", f"expected Show Mini after hide: {labels1}"

        # 8. Move and focus the main window to (40, 40) with Mini hidden, then capture the full
        # unclipped dashboard window (desktop-window-<arch>.png) and strictly verify real content.
        move_and_focus_window(main_win, 40, 40)
        main_geom = window_geometry(main_win)
        assert (
            main_geom["x"] + main_geom["width"] <= screen_w
            and main_geom["y"] + main_geom["height"] <= screen_h
        ), f"Moved main window still clipped on {screen_w}x{screen_h}: {main_geom}"

        window_shot = out_dir / f"desktop-window-{arch}.png"
        last_window_stats = {}

        def _capture_main():
            nonlocal last_window_stats
            st = capture_root_and_crop(main_geom, window_shot, kind="main_window")
            last_window_stats = st
            return st if st["non_blank"] else None

        try:
            window_stats = wait_for(
                _capture_main,
                timeout=25.0,
                interval=0.5,
                label="non-blank main desktop window render (Mini hidden)",
            )
        except RuntimeError as exc:
            raise RuntimeError(f"{exc}; last_window_stats={json.dumps(last_window_stats)}") from exc
        report["checks"]["main_window"] = {
            "ok": True,
            "window_id": main_win,
            "screen": {"width": screen_w, "height": screen_h},
            "initial_geometry": initial_main_geom,
            "geometry": main_geom,
            "mini_hidden_during_capture": True,
            "screenshot": str(window_shot),
            "image_stats": window_stats,
        }

        # Action B: Toggle Mini back on via SNI SecondaryActivate.
        sni_iface.SecondaryActivate(dbus.Int32(0), dbus.Int32(0))
        state_shown = wait_for(
            lambda: (s := read_state(state_file)) and s.get("mini_visible") is True and s,
            timeout=10.0,
            label="SecondaryActivate -> show Mini",
        )
        wait_for(
            lambda: len(find_windows_by_title("OSminiAI Mini")) >= 1,
            timeout=10.0,
            label="Mini window visible again in X11",
        )
        rev2, layout2 = menu_iface.GetLayout(
            dbus.Int32(0), dbus.Int32(-1), dbus.Array([], signature="s")
        )
        labels2 = extract_menu_labels(layout2)
        assert labels2[2]["label"] == "Hide Mini", f"expected Hide Mini after show: {labels2}"

        # Action C: Open Dashboard via SNI Activate.
        prev_actions = state_shown["actions_handled"]
        sni_iface.Activate(dbus.Int32(0), dbus.Int32(0))
        state_activated = wait_for(
            lambda: (s := read_state(state_file))
            and s.get("actions_handled", 0) > prev_actions
            and s.get("last_action") == "open_dashboard"
            and s,
            timeout=10.0,
            label="SNI Activate -> open_dashboard",
        )

        # Action D: Quit OSminiAI via DBusMenu Event.
        menu_iface.Event(dbus.Int32(4), "clicked", dbus.String(""), dbus.UInt32(0))
        exit_code = app_proc.wait(timeout=15)
        assert exit_code == 0, f"expected clean exit code 0 after Quit menu action, got {exit_code}"
        final_state = read_state(state_file)
        assert final_state and final_state.get("last_action") == "quit", (
            f"expected last_action=quit, got {final_state}"
        )

        report["checks"]["sni_tray"] = {
            "ok": True,
            "service": tray_service,
            "registered_items": registered,
            "sni_id": sni_id,
            "sni_title": sni_title,
            "sni_status": sni_status,
            "menu_path": sni_menu_path,
            "icon_pixmap": {"width": int(pw), "height": int(ph), "bytes": len(pbytes)},
            "menu_initial": labels0,
            "menu_after_hide": labels1,
            "menu_after_show": labels2,
            "actions": {
                "toggle_mini_hide": state_hidden["last_action"],
                "secondary_activate_show_mini": state_shown["last_action"],
                "activate_open_dashboard": state_activated["last_action"],
                "quit_exit_code": exit_code,
            },
        }

        # 9. Verify headless / missing-library fallback in osminiai when osminiai-desktop sits beside it.
        fb_no_display = verify_headless_fallback(
            staged_cli,
            tmp_dir,
            "no-display",
            unset_keys=["DISPLAY", "WAYLAND_DISPLAY"],
            env_overrides={},
            expected_snippets=[
                "Desktop window unavailable",
                "DISPLAY",
                "using the web dashboard instead",
            ],
        )
        fb_missing_libs = verify_headless_fallback(
            staged_cli,
            tmp_dir,
            "missing-libs",
            unset_keys=[],
            env_overrides={"OSMINIAI_DESKTOP_SIMULATE_MISSING_LIBS": "1"},
            expected_snippets=[
                "Desktop window unavailable",
                "libwebkit2gtk-4.1.so.0",
                "libgtk-3.so.0",
                "using the web dashboard instead",
            ],
        )

        broken_stage = tmp_dir / "broken-desktop-stage"
        broken_stage.mkdir(parents=True, exist_ok=True)
        broken_cli = broken_stage / "osminiai"
        broken_desktop = broken_stage / "osminiai-desktop"
        shutil.copy2(cli_bin, broken_cli)
        broken_cli.chmod(0o755)
        broken_desktop.write_text("#!/bin/sh\nexit 127\n", encoding="utf-8")
        broken_desktop.chmod(0o755)
        fb_immediate_exit = verify_headless_fallback(
            broken_cli,
            tmp_dir,
            "immediate-exit",
            unset_keys=[],
            env_overrides={},
            expected_snippets=[
                "Desktop window unavailable",
                "could not start osminiai-desktop",
                "using the web dashboard instead",
            ],
        )
        report["checks"]["headless_fallback"] = {
            "ok": True,
            "no_display": fb_no_display,
            "missing_libs": fb_missing_libs,
            "immediate_exit": fb_immediate_exit,
        }
        report["ok"] = True
    finally:
        for proc in reversed(procs):
            if proc.poll() is None:
                proc.terminate()
                try:
                    proc.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    proc.kill()
        if "log_fh" in locals():
            log_fh.close()
        report_path = out_dir / f"linux-desktop-report-{arch}.json"
        report_path.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
        print(json.dumps(report, indent=2))
        if desktop_log.is_file():
            log_text = desktop_log.read_text(encoding="utf-8", errors="replace").strip()
            if log_text:
                print(f"--- osminiai-desktop-{arch}.log ---")
                print(log_text)
        shutil.rmtree(tmp_dir, ignore_errors=True)

    return 0 if report["ok"] else 1


def main() -> int:
    parser = argparse.ArgumentParser(description="OSminiAI Linux desktop integration test")
    parser.add_argument("--watcher-only", action="store_true")
    parser.add_argument("--watcher-ready", default="")
    parser.add_argument("--desktop-bin", default="target/debug/osminiai-desktop")
    parser.add_argument("--cli-bin", default="target/debug/osminiai")
    parser.add_argument("--out-dir", default="linux-desktop-proof")
    parser.add_argument("--arch", default="")
    args = parser.parse_args()

    if args.watcher_only:
        return run_watcher_service(args.watcher_ready)
    return run_suite(args)


if __name__ == "__main__":
    sys.exit(main())
