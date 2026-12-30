use crate::{OsMiniError as E, Result};
#[cfg(target_os = "linux")]
use super::{
    now,
    policy::{class_is_blocked, eligible, is_linux_builtin, Operation},
};
#[cfg(target_os = "linux")]
use base64::{engine::general_purpose::STANDARD, Engine};
#[cfg(target_os = "linux")]
use serde_json::{json, Value};
#[cfg(target_os = "linux")]
use std::{
    collections::BTreeSet,
    fs,
    io::ErrorKind,
    path::PathBuf,
    process::{Command, Output, Stdio},
    thread,
    time::Duration,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum DisplaySession {
    X11 {
        display: String,
    },
    Wayland {
        wayland_display: Option<String>,
        x11_display: Option<String>,
    },
    NoDisplay,
}

fn non_empty(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|s| !s.is_empty())
}

pub(super) fn detect_session(
    display: Option<&str>,
    wayland_display: Option<&str>,
    xdg_session_type: Option<&str>,
) -> DisplaySession {
    let display = non_empty(display);
    let wayland = non_empty(wayland_display);
    let session_type = non_empty(xdg_session_type);
    let is_wayland_type = session_type.is_some_and(|s| s.eq_ignore_ascii_case("wayland"));

    if wayland.is_some() || is_wayland_type {
        return DisplaySession::Wayland {
            wayland_display: wayland.map(str::to_owned),
            x11_display: display.map(str::to_owned),
        };
    }

    match display {
        Some(d) => DisplaySession::X11 {
            display: d.to_owned(),
        },
        None => DisplaySession::NoDisplay,
    }
}

pub(super) fn parse_window_id(raw: &str) -> Option<u64> {
    let s = raw.trim();
    if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        u64::from_str_radix(hex, 16).ok()
    } else {
        s.parse::<u64>().ok()
    }
}

pub(super) fn format_window_id(id: u64) -> String {
    format!("0x{id:08x}")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct WmctrlEntry {
    pub window_id: u64,
    pub desktop: i32,
    pub pid: u32,
    pub bounds: [i32; 4],
    pub title: String,
}

fn split_n_fields(line: &str, n: usize) -> Option<(Vec<&str>, &str)> {
    let mut fields = Vec::with_capacity(n);
    let mut rest = line.trim_start();
    for _ in 0..n {
        if rest.is_empty() {
            return None;
        }
        let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        fields.push(&rest[..end]);
        rest = rest[end..].trim_start();
    }
    Some((fields, rest))
}

/// Parses `wmctrl -lpG` output:
/// `<wid> <desktop> <pid> <x> <y> <w> <h> <host> <title...>`
pub(super) fn parse_wmctrl_list(output: &str) -> Vec<WmctrlEntry> {
    let mut out = Vec::new();
    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some((fields, title)) = split_n_fields(trimmed, 8) else {
            continue;
        };
        let (Ok(desktop), Ok(pid), Ok(x), Ok(y), Ok(w), Ok(h)) = (
            fields[1].parse::<i32>(),
            fields[2].parse::<u32>(),
            fields[3].parse::<i32>(),
            fields[4].parse::<i32>(),
            fields[5].parse::<i32>(),
            fields[6].parse::<i32>(),
        ) else {
            continue;
        };
        let Some(window_id) = parse_window_id(fields[0]) else {
            continue;
        };
        if w <= 0 || h <= 0 {
            continue;
        }
        out.push(WmctrlEntry {
            window_id,
            desktop,
            pid,
            bounds: [x, y, x.saturating_add(w), y.saturating_add(h)],
            title: title.trim_end().to_owned(),
        });
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct XpropInfo {
    pub pid: Option<u32>,
    pub instance: String,
    pub class: String,
    pub title: String,
    pub hidden: bool,
    pub ordinary_type: bool,
}

fn parse_quoted_strings(s: &str) -> Vec<String> {
    let mut items = Vec::new();
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c != '"' {
            continue;
        }
        let mut current = String::new();
        while let Some(ch) = chars.next() {
            match ch {
                '"' => break,
                '\\' => {
                    if let Some(esc) = chars.next() {
                        match esc {
                            'n' => current.push('\n'),
                            'r' => current.push('\r'),
                            't' => current.push('\t'),
                            other => current.push(other),
                        }
                    }
                }
                other => current.push(other),
            }
        }
        items.push(current);
    }
    items
}

/// Parses output of:
/// `xprop -id <wid> _NET_WM_PID WM_CLASS _NET_WM_NAME WM_NAME _NET_WM_STATE _NET_WM_WINDOW_TYPE`
pub(super) fn parse_xprop(output: &str) -> XpropInfo {
    let mut pid = None;
    let mut instance = String::new();
    let mut class = String::new();
    let mut utf8_title: Option<String> = None;
    let mut wm_title: Option<String> = None;
    let mut hidden = false;
    let mut ordinary_type = true;

    for line in output.lines() {
        let Some((lhs, rhs)) = line.split_once('=') else {
            continue;
        };
        let key = lhs
            .split('(')
            .next()
            .unwrap_or_default()
            .trim();
        let rhs = rhs.trim();
        match key {
            "_NET_WM_PID" => {
                if let Ok(v) = rhs.parse::<u32>() {
                    if v > 0 {
                        pid = Some(v);
                    }
                }
            }
            "WM_CLASS" => {
                let parts = parse_quoted_strings(rhs);
                if let Some(first) = parts.first() {
                    instance = first.clone();
                }
                if let Some(second) = parts.get(1) {
                    class = second.clone();
                } else if !instance.is_empty() {
                    class = instance.clone();
                }
            }
            "_NET_WM_NAME" => {
                if let Some(first) = parse_quoted_strings(rhs).into_iter().next() {
                    utf8_title = Some(first);
                }
            }
            "WM_NAME" => {
                if let Some(first) = parse_quoted_strings(rhs).into_iter().next() {
                    wm_title = Some(first);
                }
            }
            "_NET_WM_STATE" => {
                if rhs
                    .split(',')
                    .any(|atom| atom.trim() == "_NET_WM_STATE_HIDDEN")
                {
                    hidden = true;
                }
            }
            "_NET_WM_WINDOW_TYPE" => {
                let atoms: Vec<&str> = rhs
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .collect();
                if !atoms.is_empty() {
                    ordinary_type = atoms.iter().any(|a| {
                        matches!(
                            *a,
                            "_NET_WM_WINDOW_TYPE_NORMAL" | "_NET_WM_WINDOW_TYPE_DIALOG"
                        )
                    });
                }
            }
            _ => {}
        }
    }

    let title = utf8_title
        .filter(|s| !s.is_empty())
        .or(wm_title)
        .unwrap_or_default();

    XpropInfo {
        pid,
        instance,
        class,
        title,
        hidden,
        ordinary_type,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct XwininfoGeometry {
    pub bounds: [i32; 4],
    pub viewable: bool,
    pub override_redirect: bool,
}

/// Parses `xwininfo -id <wid>` output for absolute bounds and map state.
pub(super) fn parse_xwininfo(output: &str) -> Option<XwininfoGeometry> {
    let mut x = None;
    let mut y = None;
    let mut w = None;
    let mut h = None;
    let mut viewable = false;
    let mut override_redirect = false;

    for line in output.lines() {
        let t = line.trim();
        if let Some(v) = t.strip_prefix("Absolute upper-left X:") {
            x = v.trim().parse::<i32>().ok();
        } else if let Some(v) = t.strip_prefix("Absolute upper-left Y:") {
            y = v.trim().parse::<i32>().ok();
        } else if let Some(v) = t.strip_prefix("Width:") {
            w = v.trim().parse::<i32>().ok();
        } else if let Some(v) = t.strip_prefix("Height:") {
            h = v.trim().parse::<i32>().ok();
        } else if let Some(v) = t.strip_prefix("Map State:") {
            viewable = v.trim() == "IsViewable";
        } else if let Some(v) = t.strip_prefix("Override Redirect State:") {
            override_redirect = v.trim().eq_ignore_ascii_case("yes");
        }
    }

    let (x, y, w, h) = (x?, y?, w?, h?);
    if w <= 0 || h <= 0 {
        return None;
    }
    Some(XwininfoGeometry {
        bounds: [x, y, x.saturating_add(w), y.saturating_add(h)],
        viewable,
        override_redirect,
    })
}

/// Parses `xwininfo -tree -id <wid>` and returns the queried window ID plus its child/descendant IDs.
pub(super) fn parse_xwininfo_tree_ids(output: &str) -> Vec<u64> {
    let mut ids = Vec::new();
    let mut in_children = false;
    for line in output.lines() {
        let t = line.trim();
        if !in_children {
            if !t.starts_with("Root window id:") && !t.starts_with("Parent window id:") {
                if let Some(rest) = t.split_once("Window id:").map(|(_, r)| r.trim()) {
                    if let Some(tok) = rest.split_whitespace().next() {
                        if let Some(id) = parse_window_id(tok) {
                            ids.push(id);
                        }
                    }
                }
            }
            if t.ends_with("child:") || t.ends_with("children:") {
                in_children = true;
            }
        } else if t.starts_with("0x") || t.starts_with("0X") {
            if let Some(tok) = t.split_whitespace().next() {
                if let Some(id) = parse_window_id(tok) {
                    ids.push(id);
                }
            }
        }
    }
    ids
}

/// Parses `xdotool getdisplaygeometry` (`"1024 768"`).
pub(super) fn parse_display_geometry(output: &str) -> Option<(i32, i32)> {
    let mut parts = output.split_whitespace();
    let w = parts.next()?.parse::<i32>().ok()?;
    let h = parts.next()?.parse::<i32>().ok()?;
    if w > 0 && h > 0 {
        Some((w, h))
    } else {
        None
    }
}

/// Parses `xrandr --current` screen size from `Screen 0: ..., current W x H, ...`.
pub(super) fn parse_xrandr_size(output: &str) -> Option<(i32, i32)> {
    for line in output.lines() {
        if let Some((_, rest)) = line.split_once("current ") {
            let chunk = rest.split(',').next().unwrap_or(rest).trim();
            let mut parts = chunk.split('x');
            let w = parts.next()?.trim().parse::<i32>().ok()?;
            let h = parts.next()?.trim().parse::<i32>().ok()?;
            if w > 0 && h > 0 {
                return Some((w, h));
            }
        }
    }
    None
}

/// Parses `xdotool getmouselocation --shell`.
pub(super) fn parse_mouse_location(output: &str) -> Option<(i32, i32, Option<u64>)> {
    let mut x = None;
    let mut y = None;
    let mut win = None;
    for line in output.lines() {
        let Some((k, v)) = line.trim().split_once('=') else {
            continue;
        };
        match k {
            "X" => x = v.trim().parse::<i32>().ok(),
            "Y" => y = v.trim().parse::<i32>().ok(),
            "WINDOW" => win = parse_window_id(v),
            _ => {}
        }
    }
    Some((x?, y?, win))
}

/// Parses real and effective UIDs from `/proc/<pid>/status` (`Uid:\t1000\t1000\t...`).
pub(super) fn parse_proc_uid(status_contents: &str) -> Option<(u32, u32)> {
    for line in status_contents.lines() {
        if let Some(rest) = line.strip_prefix("Uid:") {
            let mut parts = rest.split_whitespace();
            let real = parts.next()?.parse::<u32>().ok()?;
            let effective = parts.next()?.parse::<u32>().ok()?;
            return Some((real, effective));
        }
    }
    None
}

/// Maps every allowed `desktop_key` name to its canonical X11/xdotool key specification.
pub(super) fn xdotool_key_name(key: &str) -> Option<&'static str> {
    match key {
        "Enter" => Some("Return"),
        "Tab" => Some("Tab"),
        "Escape" => Some("Escape"),
        "Backspace" => Some("BackSpace"),
        "Delete" => Some("Delete"),
        "Left" => Some("Left"),
        "Up" => Some("Up"),
        "Right" => Some("Right"),
        "Down" => Some("Down"),
        "Home" => Some("Home"),
        "End" => Some("End"),
        "PageUp" => Some("Page_Up"),
        "PageDown" => Some("Page_Down"),
        "Ctrl+A" => Some("ctrl+a"),
        "Ctrl+C" => Some("ctrl+c"),
        "Ctrl+V" => Some("ctrl+v"),
        "Ctrl+X" => Some("ctrl+x"),
        "Ctrl+S" => Some("ctrl+s"),
        "Ctrl+Z" => Some("ctrl+z"),
        "Ctrl+Y" => Some("ctrl+y"),
        _ => None,
    }
}

/// Validates that `bytes` is a complete, well-formed PNG within pixel bounds.
pub(super) fn validate_png(bytes: &[u8]) -> Result<(u32, u32)> {
    let decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    let mut reader = decoder
        .read_info()
        .map_err(|e| E::msg(format!("invalid PNG screenshot: {e}")))?;
    let info = reader.info();
    let (w, h) = (info.width, info.height);
    if w == 0 || h == 0 || u64::from(w) * u64::from(h) > 33_554_432 {
        return Err(E::msg("screenshot PNG dimensions out of range"));
    }
    let mut buf = vec![0u8; reader.output_buffer_size()];
    reader
        .next_frame(&mut buf)
        .map_err(|e| E::msg(format!("corrupt PNG screenshot: {e}")))?;
    Ok((w, h))
}

#[cfg(target_os = "linux")]
fn blocked() -> E {
    E::Permission("desktop unavailable, expired, or target unsafe or changed".into())
}

#[cfg(target_os = "linux")]
fn current_session() -> DisplaySession {
    let display = std::env::var("DISPLAY").ok();
    let wayland = std::env::var("WAYLAND_DISPLAY").ok();
    let session_type = std::env::var("XDG_SESSION_TYPE").ok();
    detect_session(
        display.as_deref(),
        wayland.as_deref(),
        session_type.as_deref(),
    )
}

#[cfg(target_os = "linux")]
pub(super) fn preflight_for(op: &Operation) -> Result<()> {
    match current_session() {
        DisplaySession::X11 { display } => {
            if display.contains('\0') {
                return Err(E::Invalid("invalid DISPLAY environment variable".into()));
            }
            Ok(())
        }
        DisplaySession::Wayland {
            wayland_display,
            x11_display,
        } => {
            if wayland_display.as_deref().is_some_and(|s| s.contains('\0'))
                || x11_display.as_deref().is_some_and(|s| s.contains('\0'))
            {
                return Err(E::Invalid(
                    "invalid WAYLAND_DISPLAY or DISPLAY environment variable".into(),
                ));
            }
            super::wayland::preflight_for(op)
        }
        DisplaySession::NoDisplay => Err(E::msg(
            "No graphical display detected (neither WAYLAND_DISPLAY nor DISPLAY is set). Start a Wayland or X11 session to use Linux desktop control.",
        )),
    }
}

#[cfg(target_os = "linux")]
fn run_tool(program: &str, args: &[&str], install_hint: &str) -> Result<Output> {
    Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| {
            if e.kind() == ErrorKind::NotFound {
                E::msg(format!(
                    "required X11 tool '{program}' is not installed ({install_hint})"
                ))
            } else {
                E::msg(format!("failed to run '{program}': {e}"))
            }
        })
}

#[cfg(target_os = "linux")]
fn run_tool_ok(program: &str, args: &[&str], install_hint: &str) -> Result<String> {
    let out = run_tool(program, args, install_hint)?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        let detail = if stderr.is_empty() {
            format!("exit status {}", out.status)
        } else {
            stderr
        };
        return Err(E::msg(format!("X11 tool '{program}' failed: {detail}")));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

#[cfg(target_os = "linux")]
fn current_euid() -> u32 {
    unsafe { libc::geteuid() }
}

#[cfg(target_os = "linux")]
pub(super) fn application(pid: u32, apps: &[PathBuf]) -> Option<(String, bool, bool)> {
    let status = fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    let (ruid, euid) = parse_proc_uid(&status)?;
    let my_uid = current_euid();
    let elevated = ruid == 0 || euid == 0 || ruid != my_uid || euid != my_uid;

    let raw = fs::read_link(format!("/proc/{pid}/exe")).ok()?;
    if super::forbidden(&raw) {
        return None;
    }
    let canonical = raw.canonicalize().ok()?;
    if !canonical.is_file() || super::forbidden(&canonical) {
        return None;
    }
    crate::native::check_executable(&canonical).ok()?;

    if !apps.is_empty() && super::custom_allowed(&canonical, apps) {
        return Some((canonical.to_str()?.to_owned(), true, elevated));
    }

    let base = canonical
        .file_name()?
        .to_string_lossy()
        .to_ascii_lowercase();
    if is_linux_builtin(&base) {
        return Some((base, false, elevated));
    }
    None
}

#[cfg(target_os = "linux")]
#[derive(serde::Serialize)]
pub(super) struct Window {
    pub(super) window_id: String,
    pub(super) pid: u32,
    pub(super) exe: String,
    pub(super) class: String,
    pub(super) title: String,
    pub(super) bounds: [i32; 4],
    pub(super) target: String,
}

#[cfg(target_os = "linux")]
fn candidate_windows() -> Result<Vec<(u64, Option<WmctrlEntry>)>> {
    let mut seen = BTreeSet::new();
    let mut candidates = Vec::new();
    let own_pid = std::process::id();

    match Command::new("wmctrl")
        .args(["-lpG"])
        .stdin(Stdio::null())
        .output()
    {
        Ok(out) if out.status.success() => {
            let stdout = String::from_utf8_lossy(&out.stdout);
            for entry in parse_wmctrl_list(&stdout) {
                if entry.pid == own_pid
                    || entry.desktop < -1
                    || entry.bounds[2] <= entry.bounds[0]
                    || entry.bounds[3] <= entry.bounds[1]
                {
                    continue;
                }
                if seen.insert(entry.window_id) {
                    candidates.push((entry.window_id, Some(entry)));
                }
            }
            return Ok(candidates);
        }
        Ok(_) | Err(_) => {}
    }

    // Fallback when wmctrl is unavailable or no EWMH window manager is running (e.g. bare Xvfb).
    let out = run_tool(
        "xdotool",
        &["search", "--onlyvisible", "--name", ""],
        "install wmctrl and xdotool",
    )?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        if out.stdout.is_empty() && stderr.trim().is_empty() {
            return Ok(Vec::new());
        }
        return Err(E::msg(format!(
            "X11 window search failed: {}",
            stderr.trim()
        )));
    }
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        if let Some(id) = parse_window_id(line) {
            if seen.insert(id) {
                candidates.push((id, None));
            }
        }
    }
    Ok(candidates)
}

#[cfg(target_os = "linux")]
fn inspect_window(
    wid: u64,
    fallback: Option<&WmctrlEntry>,
    apps: &[PathBuf],
) -> Result<Option<Window>> {
    let wid_str = format_window_id(wid);
    let xprop_out = run_tool(
        "xprop",
        &[
            "-id",
            &wid_str,
            "_NET_WM_PID",
            "WM_CLASS",
            "_NET_WM_NAME",
            "WM_NAME",
            "_NET_WM_STATE",
            "_NET_WM_WINDOW_TYPE",
        ],
        "install x11-utils",
    )?;
    if !xprop_out.status.success() {
        return Ok(None);
    }
    let info = parse_xprop(&String::from_utf8_lossy(&xprop_out.stdout));
    if info.hidden || !info.ordinary_type {
        return Ok(None);
    }
    let pid = match info.pid.or_else(|| fallback.and_then(|e| (e.pid > 0).then_some(e.pid))) {
        Some(p) if p > 0 && p != std::process::id() => p,
        _ => return Ok(None),
    };
    let title = if !info.title.is_empty() {
        info.title
    } else {
        fallback.map(|e| e.title.clone()).unwrap_or_default()
    };
    if title.is_empty() || title.chars().count() >= 1023 {
        return Ok(None);
    }
    if class_is_blocked(&info.instance) || class_is_blocked(&info.class) {
        return Ok(None);
    }
    let Some((exe, custom, elevated)) = application(pid, apps) else {
        return Ok(None);
    };
    if !eligible(
        &exe,
        custom,
        &info.class,
        &title,
        pid == std::process::id(),
        elevated,
        true,
    ) {
        return Ok(None);
    }

    let xwin_out = run_tool("xwininfo", &["-id", &wid_str], "install x11-utils")?;
    if !xwin_out.status.success() {
        return Ok(None);
    }
    let Some(geom) = parse_xwininfo(&String::from_utf8_lossy(&xwin_out.stdout)) else {
        return Ok(None);
    };
    if !geom.viewable || geom.override_redirect {
        return Ok(None);
    }

    let mut w = Window {
        window_id: wid_str,
        pid,
        exe,
        class: info.class,
        title,
        bounds: geom.bounds,
        target: String::new(),
    };
    w.target = crate::host::digest(&serde_json::to_vec(&w)?);
    Ok(Some(w))
}

#[cfg(target_os = "linux")]
pub(super) fn windows(apps: &[PathBuf]) -> Result<Vec<Window>> {
    preflight_for(&Operation::Windows {})?;
    if matches!(current_session(), DisplaySession::Wayland { .. }) {
        return super::wayland::windows(apps);
    }
    let candidates = candidate_windows()?;
    let mut list = Vec::new();
    for (wid, fallback) in candidates {
        if let Some(w) = inspect_window(wid, fallback.as_ref(), apps)? {
            list.push(w);
        }
    }
    Ok(list)
}

#[cfg(target_os = "linux")]
pub(super) fn find(id: &str, apps: &[PathBuf]) -> Result<Window> {
    if matches!(current_session(), DisplaySession::Wayland { .. }) {
        return super::wayland::find(id, apps);
    }
    windows(apps)?
        .into_iter()
        .find(|w| w.target == id)
        .ok_or_else(blocked)
}

#[cfg(target_os = "linux")]
fn screen_size() -> Result<(i32, i32)> {
    if let Ok(out) = run_tool("xdotool", &["getdisplaygeometry"], "install xdotool") {
        if out.status.success() {
            if let Some(size) = parse_display_geometry(&String::from_utf8_lossy(&out.stdout)) {
                return Ok(size);
            }
        }
    }
    if let Ok(out) = run_tool("xrandr", &["--current"], "install x11-xserver-utils") {
        if out.status.success() {
            if let Some(size) = parse_xrandr_size(&String::from_utf8_lossy(&out.stdout)) {
                return Ok(size);
            }
        }
    }
    Err(blocked())
}

#[cfg(target_os = "linux")]
fn window_tree_contains(root_wid: u64, candidate: u64) -> bool {
    if root_wid == candidate {
        return true;
    }
    let wid_str = format_window_id(root_wid);
    let Ok(out) = Command::new("xwininfo")
        .args(["-tree", "-id", &wid_str])
        .stdin(Stdio::null())
        .output()
    else {
        return false;
    };
    if !out.status.success() {
        return false;
    }
    parse_xwininfo_tree_ids(&String::from_utf8_lossy(&out.stdout)).contains(&candidate)
}

#[cfg(target_os = "linux")]
fn active_or_focused_wid() -> Option<u64> {
    for subcmd in ["getactivewindow", "getwindowfocus"] {
        if let Ok(out) = Command::new("xdotool")
            .arg(subcmd)
            .stdin(Stdio::null())
            .output()
        {
            if out.status.success() {
                if let Some(id) = parse_window_id(&String::from_utf8_lossy(&out.stdout)) {
                    if id != 0 {
                        return Some(id);
                    }
                }
            }
        }
    }
    None
}

#[cfg(target_os = "linux")]
fn window_has_focus(wid: u64) -> bool {
    active_or_focused_wid().is_some_and(|focused| window_tree_contains(wid, focused))
}

#[cfg(target_os = "linux")]
fn focus_window(wid: u64) -> Result<()> {
    if window_has_focus(wid) {
        return Ok(());
    }
    let wid_dec = wid.to_string();
    let _ = run_tool("xdotool", &["windowraise", &wid_dec], "install xdotool")?;
    let activate = run_tool("xdotool", &["windowactivate", &wid_dec], "install xdotool")?;
    if !activate.status.success() {
        let _ = run_tool("xdotool", &["windowfocus", &wid_dec], "install xdotool")?;
    }
    for _ in 0..15 {
        if window_has_focus(wid) {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(40));
    }
    Err(blocked())
}

#[cfg(target_os = "linux")]
fn check_target(
    w: &Window,
    wid: u64,
    apps: &[PathBuf],
    point: Option<(i32, i32)>,
    expiry: u64,
) -> Result<()> {
    if now() >= expiry {
        return Err(blocked());
    }
    let current = inspect_window(wid, None, apps)?;
    if !current.is_some_and(|c| c.target == w.target) || !window_has_focus(wid) {
        return Err(blocked());
    }
    if let Some((x, y)) = point {
        if x < w.bounds[0] || x >= w.bounds[2] || y < w.bounds[1] || y >= w.bounds[3] {
            return Err(blocked());
        }
    }
    Ok(())
}

#[cfg(target_os = "linux")]
pub(super) fn input(op: &Operation, apps: &[PathBuf], permit: &super::Permit<'_>) -> Result<Value> {
    preflight_for(op)?;
    if matches!(current_session(), DisplaySession::Wayland { .. }) {
        return super::wayland::input(op, apps, permit);
    }
    let w = find(op.target().ok_or_else(blocked)?, apps)?;
    let wid = parse_window_id(&w.window_id).ok_or_else(blocked)?;
    let expiry = permit.expiry;
    permit.run(|| Ok(()))?;
    focus_window(wid)?;

    permit.run(|| {
        if let Some((x, y)) = op.point() {
            let (sw, sh) = screen_size()?;
            if x < 0 || y < 0 || x >= sw || y >= sh {
                return Err(blocked());
            }
            check_target(&w, wid, apps, Some((x, y)), expiry)?;
            let xs = x.to_string();
            let ys = y.to_string();
            run_tool_ok(
                "xdotool",
                &["mousemove", "--sync", &xs, &ys],
                "install xdotool",
            )?;
            let loc_out =
                run_tool_ok("xdotool", &["getmouselocation", "--shell"], "install xdotool")?;
            let (ax, ay, under_win) = parse_mouse_location(&loc_out).ok_or_else(blocked)?;
            if ax != x || ay != y {
                return Err(blocked());
            }
            if let Some(uwin) = under_win.filter(|&id| id != 0) {
                // Reparenting EWMH window managers (e.g. Openbox) wrap the client window in a
                // parent frame, so XQueryPointer / getmouselocation can report either a child
                // widget of `wid` or the WM frame containing `wid`.
                if !window_tree_contains(wid, uwin) && !window_tree_contains(uwin, wid) {
                    return Err(blocked());
                }
            }
            check_target(&w, wid, apps, Some((x, y)), expiry)?;
            match op {
                Operation::Click { .. } => {
                    run_tool_ok("xdotool", &["click", "--clearmodifiers", "1"], "install xdotool")?;
                }
                Operation::Right { .. } => {
                    run_tool_ok("xdotool", &["click", "--clearmodifiers", "3"], "install xdotool")?;
                }
                Operation::Double { .. } => {
                    run_tool_ok(
                        "xdotool",
                        &["click", "--clearmodifiers", "--repeat", "2", "--delay", "50", "1"],
                        "install xdotool",
                    )?;
                }
                Operation::Scroll { steps, .. } => {
                    let button = if *steps > 0 { "4" } else { "5" };
                    let count = steps.unsigned_abs().to_string();
                    run_tool_ok(
                        "xdotool",
                        &[
                            "click",
                            "--clearmodifiers",
                            "--repeat",
                            &count,
                            "--delay",
                            "25",
                            button,
                        ],
                        "install xdotool",
                    )?;
                }
                _ => return Err(blocked()),
            }
            return Ok(json!({"type":"text","text":"Input submitted"}));
        }

        match op {
            Operation::Key { key, .. } => {
                let keysym = xdotool_key_name(key).ok_or_else(blocked)?;
                check_target(&w, wid, apps, None, expiry)?;
                run_tool_ok(
                    "xdotool",
                    &["key", "--clearmodifiers", keysym],
                    "install xdotool",
                )?;
                Ok(json!({"type":"text","text":"Input submitted"}))
            }
            Operation::Type { text, .. } => {
                check_target(&w, wid, apps, None, expiry)?;
                // Type in small chunks and recheck focus/expiry between chunks so
                // focus changes cannot redirect remaining characters elsewhere.
                let chars: Vec<char> = text.chars().collect();
                for chunk in chars.chunks(32) {
                    if now() >= expiry || !window_has_focus(wid) {
                        return Err(E::msg("input failed or only partially delivered"));
                    }
                    let slice: String = chunk.iter().collect();
                    run_tool_ok(
                        "xdotool",
                        &["type", "--clearmodifiers", "--delay", "15", "--", &slice],
                        "install xdotool",
                    )
                    .map_err(|_| E::msg("input failed or only partially delivered"))?;
                }
                Ok(json!({"type":"text","text":"Input submitted"}))
            }
            _ => Err(blocked()),
        }
    })
}

#[cfg(target_os = "linux")]
pub(super) fn capture(permit: &super::Permit<'_>) -> Result<Value> {
    preflight_for(&Operation::Screenshot {})?;
    if matches!(current_session(), DisplaySession::Wayland { .. }) {
        return super::wayland::capture(permit);
    }
    let bytes = permit.run(|| {
        let tmp = tempfile::tempdir()?;
        let file = tmp.path().join("capture.png");
        let file_str = file
            .to_str()
            .ok_or_else(|| E::msg("non-UTF8 temporary screenshot path"))?;

        let backends: [(&str, &[&str]); 3] = [
            ("scrot", &[file_str]),
            ("maim", &[file_str]),
            ("import", &["-window", "root", file_str]),
        ];
        let mut found_any = false;
        let mut last_err = None;

        for (prog, args) in backends {
            match Command::new(prog).args(args).stdin(Stdio::null()).output() {
                Ok(out) => {
                    found_any = true;
                    if out.status.success() && file.is_file() {
                        if now() >= permit.expiry {
                            return Err(blocked());
                        }
                        return Ok(fs::read(&file)?);
                    }
                    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
                    last_err = Some(format!(
                        "X11 screenshot via '{prog}' failed: {}",
                        if stderr.is_empty() {
                            format!("exit status {}", out.status)
                        } else {
                            stderr
                        }
                    ));
                }
                Err(e) if e.kind() == ErrorKind::NotFound => continue,
                Err(e) => {
                    found_any = true;
                    last_err = Some(format!("failed to run '{prog}': {e}"));
                }
            }
        }

        if !found_any {
            Err(E::msg(
                "no supported X11 screenshot tool found (install scrot, maim, or imagemagick)",
            ))
        } else {
            Err(E::msg(
                last_err.unwrap_or_else(|| "X11 screenshot capture failed".into()),
            ))
        }
    })?;

    validate_png(&bytes)?;
    Ok(json!({"type":"image","mimeType":"image/png","data":STANDARD.encode(&bytes)}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_detection_handles_x11_wayland_xwayland_and_headless() {
        assert_eq!(
            detect_session(Some(":0"), None, None),
            DisplaySession::X11 {
                display: ":0".into()
            }
        );
        assert_eq!(
            detect_session(Some(":99"), Some(""), Some("x11")),
            DisplaySession::X11 {
                display: ":99".into()
            }
        );
        assert_eq!(detect_session(None, None, None), DisplaySession::NoDisplay);
        assert_eq!(
            detect_session(Some("  "), Some(""), Some("tty")),
            DisplaySession::NoDisplay
        );

        // Pure Wayland (WAYLAND_DISPLAY without DISPLAY)
        assert_eq!(
            detect_session(None, Some("wayland-0"), Some("wayland")),
            DisplaySession::Wayland {
                wayland_display: Some("wayland-0".into()),
                x11_display: None,
            }
        );

        // XDG_SESSION_TYPE=wayland without DISPLAY or WAYLAND_DISPLAY
        assert_eq!(
            detect_session(None, None, Some("Wayland")),
            DisplaySession::Wayland {
                wayland_display: None,
                x11_display: None,
            }
        );

        // Wayland with XWayland (both DISPLAY and WAYLAND_DISPLAY set)
        assert_eq!(
            detect_session(Some(":0"), Some("wayland-0"), Some("wayland")),
            DisplaySession::Wayland {
                wayland_display: Some("wayland-0".into()),
                x11_display: Some(":0".into()),
            }
        );
    }

    #[test]
    fn parses_wmctrl_window_list() {
        let sample = "\
0x00400007  0 12345  100  120  640  480  ubuntu Untitled Document 1 - gedit
0x00600003 -1 22222  50   60   300  200  host   Sticky  Multi  Space Title
0x00800001  0 33333  0    0    0    100  host   ZeroWidthIgnored
malformed line
";
        let list = parse_wmctrl_list(sample);
        assert_eq!(list.len(), 2);
        assert_eq!(
            list[0],
            WmctrlEntry {
                window_id: 0x0040_0007,
                desktop: 0,
                pid: 12345,
                bounds: [100, 120, 740, 600],
                title: "Untitled Document 1 - gedit".into(),
            }
        );
        assert_eq!(
            list[1],
            WmctrlEntry {
                window_id: 0x0060_0003,
                desktop: -1,
                pid: 22222,
                bounds: [50, 60, 350, 260],
                title: "Sticky  Multi  Space Title".into(),
            }
        );
        assert_eq!(format_window_id(list[0].window_id), "0x00400007");
        assert_eq!(parse_window_id("2097168"), Some(0x20_0010));
    }

    #[test]
    fn parses_xprop_metadata() {
        let sample = r#"
_NET_WM_PID(CARDINAL) = 4567
WM_CLASS(STRING) = "gedit", "Gedit"
_NET_WM_NAME(UTF8_STRING) = "Notes — \"Draft\" 1"
WM_NAME(STRING) = "Fallback Title"
_NET_WM_STATE(ATOM) = _NET_WM_STATE_FOCUSED
_NET_WM_WINDOW_TYPE(ATOM) = _NET_WM_WINDOW_TYPE_NORMAL
"#;
        let info = parse_xprop(sample);
        assert_eq!(info.pid, Some(4567));
        assert_eq!(info.instance, "gedit");
        assert_eq!(info.class, "Gedit");
        assert_eq!(info.title, "Notes — \"Draft\" 1");
        assert!(!info.hidden);
        assert!(info.ordinary_type);

        let hidden_dock = r#"
_NET_WM_PID:  not found.
WM_CLASS(STRING) = "panel"
WM_NAME(STRING) = "Top Bar"
_NET_WM_STATE(ATOM) = _NET_WM_STATE_HIDDEN, _NET_WM_STATE_SKIP_TASKBAR
_NET_WM_WINDOW_TYPE(ATOM) = _NET_WM_WINDOW_TYPE_DOCK
"#;
        let info2 = parse_xprop(hidden_dock);
        assert_eq!(info2.pid, None);
        assert_eq!(info2.instance, "panel");
        assert_eq!(info2.class, "panel");
        assert_eq!(info2.title, "Top Bar");
        assert!(info2.hidden);
        assert!(!info2.ordinary_type);
    }

    #[test]
    fn parses_xwininfo_geometry_and_tree() {
        let geom_sample = "\
xwininfo: Window id: 0x200010 \"Test Window\"

  Absolute upper-left X:  120
  Absolute upper-left Y:  100
  Width: 520
  Height: 260
  Map State: IsViewable
  Override Redirect State: no
";
        let g = parse_xwininfo(geom_sample).unwrap();
        assert_eq!(g.bounds, [120, 100, 640, 360]);
        assert!(g.viewable);
        assert!(!g.override_redirect);

        let tree_sample = "\
xwininfo: Window id: 0x200010 \"Test Window\"

  Root window id: 0x21f (the root window) (has no name)
  Parent window id: 0x400001 (has no name)
     2 children:
     0x200011 (has no name): ()  360x25+20+40  +140+140
        1 child:
        0x200012 (has no name): ()  100x20+0+0  +140+140
";
        let ids = parse_xwininfo_tree_ids(tree_sample);
        assert_eq!(ids, vec![0x20_0010, 0x20_0011, 0x20_0012]);
        assert!(!ids.contains(&0x21f));
        assert!(!ids.contains(&0x40_0001));
    }

    #[test]
    fn parses_screen_mouse_proc_uid_keys_and_png() {
        assert_eq!(parse_display_geometry("1280 720\n"), Some((1280, 720)));
        assert_eq!(parse_display_geometry("0 720"), None);
        assert_eq!(
            parse_xrandr_size(
                "Screen 0: minimum 1 x 1, current 1024 x 768, maximum 1024 x 768\n"
            ),
            Some((1024, 768))
        );
        assert_eq!(
            parse_mouse_location("X=250\nY=160\nSCREEN=0\nWINDOW=2097168\n"),
            Some((250, 160, Some(2_097_168)))
        );
        assert_eq!(
            parse_proc_uid("Name:\tgedit\nUid:\t1000\t1000\t1000\t1000\nGid:\t1000\n"),
            Some((1000, 1000))
        );
        assert_eq!(parse_proc_uid("Uid:\t0\t0\t0\t0\n"), Some((0, 0)));

        // Every key in desktop_control::KEYS must have a valid xdotool mapping.
        for key in super::super::KEYS {
            assert!(
                xdotool_key_name(key).is_some(),
                "missing xdotool mapping for key {key}"
            );
        }
        assert_eq!(xdotool_key_name("Enter"), Some("Return"));
        assert_eq!(xdotool_key_name("Ctrl+A"), Some("ctrl+a"));
        assert_eq!(xdotool_key_name("Win"), None);

        // PNG validation accepts valid PNG and rejects corrupt data.
        let mut png_bytes = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut png_bytes, 2, 2);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            let mut writer = enc.write_header().unwrap();
            writer.write_image_data(&[255u8; 16]).unwrap();
        }
        assert_eq!(validate_png(&png_bytes).unwrap(), (2, 2));
        assert!(validate_png(b"not a png").is_err());
    }
}
