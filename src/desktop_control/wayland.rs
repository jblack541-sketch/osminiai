//! Linux Wayland desktop control backend using `xdg-desktop-portal`
//! (`org.freedesktop.portal.Screenshot` and `org.freedesktop.portal.RemoteDesktop`),
//! plus optional Sway IPC (`swaymsg` when `SWAYSOCK` is set) for window listing
//! and focus verification.

use super::{
    policy::Operation,
    wayland_dbus::DbusValue,
};
use crate::{OsMiniError as E, Result};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

#[cfg(target_os = "linux")]
use super::{
    linux::{application, validate_png, Window},
    now,
    policy::{class_is_blocked, eligible},
    wayland_dbus::{DbusCallError, DbusConnection},
};
#[cfg(target_os = "linux")]
use base64::{engine::general_purpose::STANDARD, Engine};
#[cfg(target_os = "linux")]
use parking_lot::Mutex;
#[cfg(target_os = "linux")]
use serde_json::json;
#[cfg(target_os = "linux")]
use std::{
    fs,
    io::ErrorKind,
    process::{Command, Stdio},
    thread,
    time::Duration,
};

pub(super) const PORTAL_BUS: &str = "org.freedesktop.portal.Desktop";
#[cfg(target_os = "linux")]
pub(super) const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
pub(super) const SCREENSHOT_IFACE: &str = "org.freedesktop.portal.Screenshot";
pub(super) const REMOTE_DESKTOP_IFACE: &str = "org.freedesktop.portal.RemoteDesktop";
#[cfg(target_os = "linux")]
const REQUEST_IFACE: &str = "org.freedesktop.portal.Request";
#[cfg(target_os = "linux")]
const SESSION_IFACE: &str = "org.freedesktop.portal.Session";

pub(super) const PORTAL_TARGET_ID: &str = "wayland-portal";

#[cfg(target_os = "linux")]
const DEVICE_KEYBOARD: u32 = 1;
#[cfg(target_os = "linux")]
const DEVICE_POINTER: u32 = 2;
#[cfg(target_os = "linux")]
const DEVICE_KEYBOARD_AND_POINTER: u32 = DEVICE_KEYBOARD | DEVICE_POINTER;
#[cfg(target_os = "linux")]
const PERSIST_APPLICATION: u32 = 1;

pub(super) const BTN_LEFT: i32 = 0x110;
pub(super) const BTN_RIGHT: i32 = 0x111;

#[cfg(target_os = "linux")]
const STATE_RELEASED: u32 = 0;
#[cfg(target_os = "linux")]
const STATE_PRESSED: u32 = 1;

const XK_CONTROL_L: i32 = 0xffe3;
const KEY_LEFTCTRL: i32 = 29;

pub(super) fn wayland_window_listing_unsupported_msg() -> String {
    "Wayland desktop window listing and focus are not supported on this compositor: xdg-desktop-portal intentionally does not expose global window listing or focus on Wayland. Run under Sway (with SWAYSOCK and swaymsg) for per-window listing and focus, or switch to an X11 session; screenshot and RemoteDesktop portal input remain available on Wayland (use target \"wayland-portal\" for portal-session input).".into()
}

pub(super) fn missing_portal_msg(interface: &str, detail: &str) -> String {
    format!(
        "Wayland desktop control requires xdg-desktop-portal interface '{interface}' on '{PORTAL_BUS}', which is unavailable ({detail}). Install and start xdg-desktop-portal with a backend for your compositor (for example xdg-desktop-portal-gnome, xdg-desktop-portal-kde, xdg-desktop-portal-gtk, or xdg-desktop-portal-wlr)."
    )
}

/// Converts a `file://` URI returned by `org.freedesktop.portal.Screenshot`
/// into a validated local filesystem path.
pub(super) fn parse_file_uri(uri: &str) -> Result<PathBuf> {
    let trimmed = uri.trim();
    let rest = trimmed
        .strip_prefix("file://")
        .ok_or_else(|| E::msg(format!("Wayland screenshot portal returned non-file URI: {trimmed}")))?;
    let path_part = if let Some(p) = rest.strip_prefix("localhost/") {
        format!("/{p}")
    } else if rest.starts_with('/') {
        rest.to_owned()
    } else {
        return Err(E::msg(format!(
            "Wayland screenshot portal returned remote or invalid file URI: {trimmed}"
        )));
    };
    let decoded = percent_encoding::percent_decode_str(&path_part)
        .decode_utf8()
        .map_err(|_| E::msg("Wayland screenshot URI contains invalid UTF-8"))?;
    if decoded.contains('\0') || !decoded.starts_with('/') {
        return Err(E::msg("Wayland screenshot URI resolved to an invalid path"));
    }
    Ok(PathBuf::from(decoded.into_owned()))
}

/// Returns `true` only when `path` lives inside a temporary/runtime/cache
/// directory so user-saved files (e.g. `~/Pictures`) are never deleted.
pub(super) fn should_cleanup_screenshot_path(path: &Path, temp_dirs: &[PathBuf]) -> bool {
    temp_dirs
        .iter()
        .any(|dir| !dir.as_os_str().is_empty() && path.starts_with(dir))
}

pub(super) fn validate_jpeg(bytes: &[u8]) -> Result<()> {
    if bytes.len() < 4 || bytes.len() > 64 * 1024 * 1024 {
        return Err(E::msg("JPEG screenshot size out of range"));
    }
    if !bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        return Err(E::msg("invalid JPEG screenshot header"));
    }
    // Trim trailing zero padding if any, then require EOI marker (0xFF 0xD9).
    let trimmed = bytes
        .iter()
        .rposition(|&b| b != 0)
        .map(|i| &bytes[..=i])
        .unwrap_or(bytes);
    if !trimmed.ends_with(&[0xff, 0xd9]) {
        return Err(E::msg("corrupt or truncated JPEG screenshot"));
    }
    Ok(())
}

pub(super) fn detect_and_validate_image(bytes: &[u8]) -> Result<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        #[cfg(target_os = "linux")]
        validate_png(bytes)?;
        #[cfg(not(target_os = "linux"))]
        super::linux::validate_png(bytes)?;
        return Ok("image/png");
    }
    if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        validate_jpeg(bytes)?;
        return Ok("image/jpeg");
    }
    Err(E::msg(
        "Wayland screenshot portal returned unsupported or corrupt image bytes (expected PNG or JPEG)",
    ))
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct PortalResponse {
    pub code: u32,
    pub results: BTreeMap<String, DbusValue>,
}

pub(super) fn parse_request_response(body: &[DbusValue]) -> Result<PortalResponse> {
    let code = body
        .first()
        .and_then(DbusValue::as_u32)
        .ok_or_else(|| E::msg("malformed xdg-desktop-portal Request::Response (missing code)"))?;
    let results = body
        .get(1)
        .and_then(DbusValue::as_dict_sv)
        .ok_or_else(|| E::msg("malformed xdg-desktop-portal Request::Response (missing results)"))?;
    Ok(PortalResponse { code, results })
}

pub(super) fn extract_screenshot_uri(resp: &PortalResponse) -> Result<String> {
    match resp.code {
        0 => {}
        1 => {
            return Err(E::msg(
                "Wayland screenshot was cancelled by the user in org.freedesktop.portal.Screenshot",
            ))
        }
        other => {
            return Err(E::msg(format!(
                "Wayland screenshot failed in org.freedesktop.portal.Screenshot (response code {other})"
            )))
        }
    }
    resp.results
        .get("uri")
        .and_then(DbusValue::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned)
        .ok_or_else(|| {
            E::msg("org.freedesktop.portal.Screenshot succeeded without returning a 'uri' field")
        })
}

pub(super) fn extract_session_handle(resp: &PortalResponse, fallback_path: &str) -> Result<String> {
    match resp.code {
        0 => {}
        1 => {
            return Err(E::msg(
                "Wayland RemoteDesktop session creation was cancelled in org.freedesktop.portal.RemoteDesktop",
            ))
        }
        other => {
            return Err(E::msg(format!(
                "org.freedesktop.portal.RemoteDesktop CreateSession failed (response code {other})"
            )))
        }
    }
    let handle = resp
        .results
        .get("session_handle")
        .and_then(DbusValue::as_str)
        .filter(|s| s.starts_with('/'))
        .unwrap_or(fallback_path);
    if !handle.starts_with('/') {
        return Err(E::msg(
            "org.freedesktop.portal.RemoteDesktop did not return a valid session handle",
        ));
    }
    Ok(handle.to_owned())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PortalStream {
    pub node_id: u32,
    pub size: Option<(i32, i32)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct StartInfo {
    #[cfg_attr(not(test), allow(dead_code))]
    pub devices: Option<u32>,
    pub streams: Vec<PortalStream>,
    #[cfg_attr(not(test), allow(dead_code))]
    pub restore_token: Option<String>,
}

pub(super) fn extract_start_info(resp: &PortalResponse) -> Result<StartInfo> {
    match resp.code {
        0 => {}
        1 => {
            return Err(E::msg(
                "Wayland RemoteDesktop authorization was cancelled by the user in org.freedesktop.portal.RemoteDesktop",
            ))
        }
        other => {
            return Err(E::msg(format!(
                "org.freedesktop.portal.RemoteDesktop Start failed (response code {other})"
            )))
        }
    }
    let devices = resp.results.get("devices").and_then(DbusValue::as_u32);
    let restore_token = resp
        .results
        .get("restore_token")
        .and_then(DbusValue::as_str)
        .map(str::to_owned);
    let mut streams = Vec::new();
    if let Some(DbusValue::Array(_, entries)) = resp.results.get("streams").map(DbusValue::unwrap_variant) {
        for entry in entries {
            if let DbusValue::Struct(fields) = entry.unwrap_variant() {
                if let Some(node_id) = fields.first().and_then(DbusValue::as_u32) {
                    let size = fields
                        .get(1)
                        .and_then(DbusValue::as_dict_sv)
                        .and_then(|props| {
                            if let Some(DbusValue::Struct(dims)) =
                                props.get("size").map(DbusValue::unwrap_variant)
                            {
                                let w = dims
                                    .first()
                                    .and_then(|v| v.as_i32().or_else(|| v.as_u32().and_then(|u| i32::try_from(u).ok())));
                                let h = dims
                                    .get(1)
                                    .and_then(|v| v.as_i32().or_else(|| v.as_u32().and_then(|u| i32::try_from(u).ok())));
                                match (w, h) {
                                    (Some(w), Some(h)) if w > 0 && h > 0 => Some((w, h)),
                                    _ => None,
                                }
                            } else {
                                None
                            }
                        });
                    streams.push(PortalStream { node_id, size });
                }
            }
        }
    }
    Ok(StartInfo {
        devices,
        streams,
        restore_token,
    })
}

/// Maps every allowed `desktop_key` name to X11/XKB keysym sequence(s) for
/// `org.freedesktop.portal.RemoteDesktop.NotifyKeyboardKeysym`.
pub(super) fn wayland_keysym_sequence(key: &str) -> Option<Vec<i32>> {
    let seq: &[i32] = match key {
        "Enter" => &[0xff0d],
        "Tab" => &[0xff09],
        "Escape" => &[0xff1b],
        "Backspace" => &[0xff08],
        "Delete" => &[0xffff],
        "Left" => &[0xff51],
        "Up" => &[0xff52],
        "Right" => &[0xff53],
        "Down" => &[0xff54],
        "Home" => &[0xff50],
        "End" => &[0xff57],
        "PageUp" => &[0xff55],
        "PageDown" => &[0xff56],
        "Ctrl+A" => &[XK_CONTROL_L, 0x0061],
        "Ctrl+C" => &[XK_CONTROL_L, 0x0063],
        "Ctrl+V" => &[XK_CONTROL_L, 0x0076],
        "Ctrl+X" => &[XK_CONTROL_L, 0x0078],
        "Ctrl+S" => &[XK_CONTROL_L, 0x0073],
        "Ctrl+Z" => &[XK_CONTROL_L, 0x007a],
        "Ctrl+Y" => &[XK_CONTROL_L, 0x0079],
        _ => return None,
    };
    Some(seq.to_vec())
}

/// Maps every allowed `desktop_key` name to Linux evdev keycode sequence(s) for
/// `org.freedesktop.portal.RemoteDesktop.NotifyKeyboardKeycode`.
pub(super) fn wayland_keycode_sequence(key: &str) -> Option<Vec<i32>> {
    let seq: &[i32] = match key {
        "Enter" => &[28],
        "Tab" => &[15],
        "Escape" => &[1],
        "Backspace" => &[14],
        "Delete" => &[111],
        "Left" => &[105],
        "Up" => &[103],
        "Right" => &[106],
        "Down" => &[108],
        "Home" => &[102],
        "End" => &[107],
        "PageUp" => &[104],
        "PageDown" => &[109],
        "Ctrl+A" => &[KEY_LEFTCTRL, 30],
        "Ctrl+C" => &[KEY_LEFTCTRL, 46],
        "Ctrl+V" => &[KEY_LEFTCTRL, 47],
        "Ctrl+X" => &[KEY_LEFTCTRL, 45],
        "Ctrl+S" => &[KEY_LEFTCTRL, 31],
        "Ctrl+Z" => &[KEY_LEFTCTRL, 44],
        "Ctrl+Y" => &[KEY_LEFTCTRL, 21],
        _ => return None,
    };
    Some(seq.to_vec())
}

/// Converts a single printable Unicode character to an X11/XKB keysym.
pub(super) fn char_to_keysym(ch: char) -> Option<i32> {
    let cp = ch as u32;
    if (0x20..=0x7e).contains(&cp) || (0xa0..=0xff).contains(&cp) {
        Some(cp as i32)
    } else if cp >= 0x100 && cp <= 0x10_ffff && !ch.is_control() {
        Some((0x0100_0000 | cp) as i32)
    } else {
        None
    }
}

/// Maps pointer click operations to Linux evdev button codes.
pub(super) fn evdev_button(op: &Operation) -> Option<i32> {
    match op {
        Operation::Click { .. } | Operation::Double { .. } => Some(BTN_LEFT),
        Operation::Right { .. } => Some(BTN_RIGHT),
        _ => None,
    }
}

/// Converts OSminiAI wheel steps (positive = up, negative = down) to
/// Wayland `NotifyPointerAxis` vertical delta (negative = up, positive = down).
pub(super) fn scroll_axis_delta(steps: i8) -> f64 {
    -f64::from(steps) * 15.0
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SwayWindowNode {
    pub con_id: u64,
    pub pid: u32,
    pub app_id: String,
    pub wm_class: String,
    pub wm_instance: String,
    pub name: String,
    pub bounds: [i32; 4],
    pub focused: bool,
    pub visible: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SwayTreeSnapshot {
    pub windows: Vec<SwayWindowNode>,
    pub output_bounds: Option<[i32; 4]>,
}

fn parse_sway_rect(v: &Value) -> Option<[i32; 4]> {
    let x = i32::try_from(v.get("x")?.as_i64()?).ok()?;
    let y = i32::try_from(v.get("y")?.as_i64()?).ok()?;
    let w = i32::try_from(v.get("width")?.as_i64()?).ok()?;
    let h = i32::try_from(v.get("height")?.as_i64()?).ok()?;
    if w <= 0 || h <= 0 {
        return None;
    }
    Some([x, y, x.saturating_add(w), y.saturating_add(h)])
}

fn walk_sway_node(
    node: &Value,
    in_scratch: bool,
    out_windows: &mut Vec<SwayWindowNode>,
    out_bounds: &mut Option<[i32; 4]>,
) {
    let node_type = node.get("type").and_then(Value::as_str).unwrap_or("");
    let name = node.get("name").and_then(Value::as_str).unwrap_or("");
    let scratch = in_scratch || name == "__i3_scratch" || name == "__i3";

    if node_type == "output" && !scratch {
        let active = node.get("active").and_then(Value::as_bool).unwrap_or(true);
        if active {
            if let Some(r) = node.get("rect").and_then(parse_sway_rect) {
                *out_bounds = Some(match *out_bounds {
                    None => r,
                    Some(cur) => [
                        cur[0].min(r[0]),
                        cur[1].min(r[1]),
                        cur[2].max(r[2]),
                        cur[3].max(r[3]),
                    ],
                });
            }
        }
    }

    if !scratch && matches!(node_type, "con" | "floating_con") {
        if let Some(pid) = node
            .get("pid")
            .and_then(Value::as_u64)
            .and_then(|p| u32::try_from(p).ok())
            .filter(|&p| p > 0)
        {
            if let (Some(con_id), Some(bounds)) = (
                node.get("id").and_then(Value::as_u64),
                node.get("rect").and_then(parse_sway_rect),
            ) {
                let app_id = node
                    .get("app_id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let wp = node.get("window_properties");
                let wm_class = wp
                    .and_then(|w| w.get("class"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let wm_instance = wp
                    .and_then(|w| w.get("instance"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let focused = node
                    .get("focused")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let visible = node
                    .get("visible")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                out_windows.push(SwayWindowNode {
                    con_id,
                    pid,
                    app_id,
                    wm_class,
                    wm_instance,
                    name: name.to_owned(),
                    bounds,
                    focused,
                    visible,
                });
            }
        }
    }

    for key in ["nodes", "floating_nodes"] {
        if let Some(children) = node.get(key).and_then(Value::as_array) {
            for child in children {
                walk_sway_node(child, scratch, out_windows, out_bounds);
            }
        }
    }
}

/// Parses `swaymsg -t get_tree` JSON output into visible window nodes and output bounds.
pub(super) fn parse_sway_tree(raw_json: &str) -> Result<SwayTreeSnapshot> {
    let root: Value = serde_json::from_str(raw_json)
        .map_err(|e| E::msg(format!("failed to parse swaymsg -t get_tree JSON: {e}")))?;
    let mut windows = Vec::new();
    let mut output_bounds = None;
    walk_sway_node(&root, false, &mut windows, &mut output_bounds);
    Ok(SwayTreeSnapshot {
        windows,
        output_bounds,
    })
}

pub(super) fn parse_sway_window_id(window_id: &str) -> Option<u64> {
    window_id.strip_prefix("sway:")?.parse::<u64>().ok()
}

#[cfg(target_os = "linux")]
fn blocked() -> E {
    E::Permission("desktop unavailable, expired, or target unsafe or changed".into())
}

#[cfg(target_os = "linux")]
fn has_sway_ipc() -> bool {
    std::env::var("SWAYSOCK")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .is_some_and(|s| Path::new(&s).exists())
}

#[cfg(target_os = "linux")]
fn run_swaymsg(args: &[&str]) -> Result<String> {
    let out = Command::new("swaymsg")
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| {
            if e.kind() == ErrorKind::NotFound {
                E::msg(wayland_window_listing_unsupported_msg())
            } else {
                E::msg(format!("failed to run swaymsg: {e}"))
            }
        })?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        return Err(E::msg(format!(
            "swaymsg failed: {}",
            if stderr.is_empty() {
                format!("exit status {}", out.status)
            } else {
                stderr
            }
        )));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

#[cfg(target_os = "linux")]
fn sway_tree() -> Result<SwayTreeSnapshot> {
    let raw = run_swaymsg(&["-t", "get_tree"])?;
    parse_sway_tree(&raw)
}

#[cfg(target_os = "linux")]
fn sway_node_to_window(node: &SwayWindowNode, apps: &[PathBuf]) -> Result<Option<Window>> {
    if !node.visible || node.pid == std::process::id() {
        return Ok(None);
    }
    if node.name.is_empty() || node.name.chars().count() >= 1023 {
        return Ok(None);
    }
    let class = if !node.app_id.is_empty() {
        node.app_id.clone()
    } else if !node.wm_class.is_empty() {
        node.wm_class.clone()
    } else {
        node.wm_instance.clone()
    };
    if class_is_blocked(&node.app_id)
        || class_is_blocked(&node.wm_class)
        || class_is_blocked(&node.wm_instance)
    {
        return Ok(None);
    }
    let Some((exe, custom, elevated)) = application(node.pid, apps) else {
        return Ok(None);
    };
    if !eligible(
        &exe,
        custom,
        &class,
        &node.name,
        node.pid == std::process::id(),
        elevated,
        true,
    ) {
        return Ok(None);
    }
    let mut w = Window {
        window_id: format!("sway:{}", node.con_id),
        pid: node.pid,
        exe,
        class,
        title: node.name.clone(),
        bounds: node.bounds,
        target: String::new(),
    };
    w.target = crate::host::digest(&serde_json::to_vec(&w)?);
    Ok(Some(w))
}

#[cfg(target_os = "linux")]
pub(super) fn windows(apps: &[PathBuf]) -> Result<Vec<Window>> {
    if !has_sway_ipc() {
        return Err(E::msg(wayland_window_listing_unsupported_msg()));
    }
    let snap = sway_tree()?;
    let mut list = Vec::new();
    for node in &snap.windows {
        if let Some(w) = sway_node_to_window(node, apps)? {
            list.push(w);
        }
    }
    Ok(list)
}

#[cfg(target_os = "linux")]
pub(super) fn find(id: &str, apps: &[PathBuf]) -> Result<Window> {
    if has_sway_ipc() {
        return windows(apps)?
            .into_iter()
            .find(|w| w.target == id)
            .ok_or_else(blocked);
    }
    if id == PORTAL_TARGET_ID {
        return Ok(Window {
            window_id: PORTAL_TARGET_ID.into(),
            pid: 0,
            exe: PORTAL_BUS.into(),
            class: REMOTE_DESKTOP_IFACE.into(),
            title: "Wayland xdg-desktop-portal RemoteDesktop session (global window listing/focus unavailable on this compositor)".into(),
            bounds: [0, 0, 0, 0],
            target: PORTAL_TARGET_ID.into(),
        });
    }
    Err(E::msg(wayland_window_listing_unsupported_msg()))
}

#[cfg(target_os = "linux")]
fn check_portal_interface(conn: &mut DbusConnection, interface: &str) -> Result<u32> {
    match conn.call_method_raw(
        PORTAL_BUS,
        PORTAL_PATH,
        "org.freedesktop.DBus.Properties",
        "Get",
        &[
            DbusValue::String(interface.to_owned()),
            DbusValue::String("version".into()),
        ],
        Duration::from_secs(5),
    ) {
        Ok(vals) => Ok(vals.first().and_then(DbusValue::as_u32).unwrap_or(1)),
        Err(err) => {
            if err.error_name == "org.freedesktop.DBus.Error.ServiceUnknown"
                || err.error_name == "org.freedesktop.DBus.Error.NameHasNoOwner"
            {
                return Err(E::msg(missing_portal_msg(interface, &err.to_string())));
            }
            // Fall back to Introspect in case a portal omits the version property.
            match conn.call_method_raw(
                PORTAL_BUS,
                PORTAL_PATH,
                "org.freedesktop.DBus.Introspectable",
                "Introspect",
                &[],
                Duration::from_secs(5),
            ) {
                Ok(xml_vals) => {
                    let xml = xml_vals.first().and_then(DbusValue::as_str).unwrap_or("");
                    if xml.contains(&format!("name=\"{interface}\""))
                        || xml.contains(&format!("name='{interface}'"))
                    {
                        Ok(1)
                    } else {
                        Err(E::msg(missing_portal_msg(
                            interface,
                            "interface not exported on /org/freedesktop/portal/desktop",
                        )))
                    }
                }
                Err(intro_err) => Err(E::msg(missing_portal_msg(
                    interface,
                    &intro_err.to_string(),
                ))),
            }
        }
    }
}

#[cfg(target_os = "linux")]
pub(super) fn preflight_for(op: &Operation) -> Result<()> {
    match op {
        Operation::Windows {} => {
            if !has_sway_ipc() {
                return Err(E::msg(wayland_window_listing_unsupported_msg()));
            }
            let _ = run_swaymsg(&["-t", "get_version"])?;
            Ok(())
        }
        Operation::Screenshot {} => {
            let mut conn = DbusConnection::connect_session()
                .map_err(|e| E::msg(missing_portal_msg(SCREENSHOT_IFACE, &e.to_string())))?;
            let _ = check_portal_interface(&mut conn, SCREENSHOT_IFACE)?;
            Ok(())
        }
        _ => {
            let mut conn = DbusConnection::connect_session()
                .map_err(|e| E::msg(missing_portal_msg(REMOTE_DESKTOP_IFACE, &e.to_string())))?;
            let _ = check_portal_interface(&mut conn, REMOTE_DESKTOP_IFACE)?;
            Ok(())
        }
    }
}

#[cfg(target_os = "linux")]
fn make_token(prefix: &str) -> String {
    let raw = uuid::Uuid::new_v4().simple().to_string();
    format!("{prefix}_{raw}")
}

#[cfg(target_os = "linux")]
fn portal_request(
    conn: &mut DbusConnection,
    interface: &str,
    method: &str,
    args: &[DbusValue],
    handle_token: &str,
    timeout: Duration,
) -> Result<PortalResponse> {
    let expected_path = format!(
        "/org/freedesktop/portal/desktop/request/{}/{handle_token}",
        conn.sender_token()
    );
    let rule = format!(
        "type='signal',interface='{REQUEST_IFACE}',member='Response'"
    );
    conn.add_match(&rule)?;

    let call_res = conn.call_method_raw(
        PORTAL_BUS,
        PORTAL_PATH,
        interface,
        method,
        args,
        Duration::from_secs(10),
    );
    let actual_path = match call_res {
        Ok(vals) => vals
            .first()
            .and_then(DbusValue::as_str)
            .unwrap_or(&expected_path)
            .to_owned(),
        Err(err) => {
            conn.remove_match(&rule);
            return Err(E::msg(format!(
                "xdg-desktop-portal {interface}.{method} failed: {err}"
            )));
        }
    };

    let sig_res = conn.wait_for_signal(timeout, |msg| {
        msg.interface.as_deref() == Some(REQUEST_IFACE)
            && msg.member.as_deref() == Some("Response")
            && (msg.path.as_deref() == Some(actual_path.as_str())
                || msg.path.as_deref() == Some(expected_path.as_str()))
    });
    conn.remove_match(&rule);
    let sig = sig_res?;
    parse_request_response(&sig.body)
}

#[cfg(target_os = "linux")]
fn known_temp_dirs() -> Vec<PathBuf> {
    let mut dirs = vec![std::env::temp_dir(), PathBuf::from("/tmp")];
    for var in ["TMPDIR", "XDG_RUNTIME_DIR", "XDG_CACHE_HOME"] {
        if let Ok(val) = std::env::var(var) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                dirs.push(PathBuf::from(trimmed));
            }
        }
    }
    dirs
}

#[cfg(target_os = "linux")]
pub(super) fn capture(permit: &super::Permit<'_>) -> Result<Value> {
    permit.run(|| Ok(()))?;
    let remaining_secs = permit.expiry.saturating_sub(now()).clamp(1, 45);
    let mut conn = DbusConnection::connect_session()
        .map_err(|e| E::msg(missing_portal_msg(SCREENSHOT_IFACE, &e.to_string())))?;
    let _ = check_portal_interface(&mut conn, SCREENSHOT_IFACE)?;

    let token = make_token("osminiai_shot");
    let options = DbusValue::dict_sv(vec![
        ("handle_token", DbusValue::String(token.clone())),
        ("modal", DbusValue::Bool(false)),
        ("interactive", DbusValue::Bool(false)),
    ]);
    let resp = portal_request(
        &mut conn,
        SCREENSHOT_IFACE,
        "Screenshot",
        &[DbusValue::String(String::new()), options],
        &token,
        Duration::from_secs(remaining_secs),
    )?;
    let uri = extract_screenshot_uri(&resp)?;
    let path = parse_file_uri(&uri)?;

    // Recheck revocation/expiry after portal dialog returns before reading pixels.
    permit.run(|| Ok(()))?;
    let bytes = fs::read(&path).map_err(|e| {
        E::msg(format!(
            "failed to read screenshot returned by org.freedesktop.portal.Screenshot ({}): {e}",
            path.display()
        ))
    })?;
    let temp_dirs = known_temp_dirs();
    if should_cleanup_screenshot_path(&path, &temp_dirs) {
        let _ = fs::remove_file(&path);
    }

    let mime = detect_and_validate_image(&bytes)?;
    Ok(json!({
        "type": "image",
        "mimeType": mime,
        "data": STANDARD.encode(&bytes)
    }))
}

#[cfg(target_os = "linux")]
struct CachedRemoteDesktop {
    generation: uuid::Uuid,
    wayland_display: String,
    dbus_address: String,
    conn: DbusConnection,
    session_handle: String,
    stream_node_id: Option<u32>,
    stream_size: Option<(i32, i32)>,
    last_pointer: Option<(f64, f64)>,
}

#[cfg(target_os = "linux")]
static CACHED_SESSION: Mutex<Option<CachedRemoteDesktop>> = Mutex::new(None);

#[cfg(target_os = "linux")]
fn close_session_handle(session: &mut CachedRemoteDesktop) {
    let _ = session.conn.call_method_raw(
        PORTAL_BUS,
        &session.session_handle,
        SESSION_IFACE,
        "Close",
        &[],
        Duration::from_secs(1),
    );
}

#[cfg(target_os = "linux")]
pub(super) fn close_cached_session() {
    let mut guard = CACHED_SESSION.lock();
    if let Some(mut session) = guard.take() {
        close_session_handle(&mut session);
    }
}

#[cfg(target_os = "linux")]
fn query_supported_persist_modes(conn: &mut DbusConnection) -> u32 {
    conn.call_method_raw(
        PORTAL_BUS,
        PORTAL_PATH,
        "org.freedesktop.DBus.Properties",
        "Get",
        &[
            DbusValue::String(REMOTE_DESKTOP_IFACE.into()),
            DbusValue::String("SupportedPersistModes".into()),
        ],
        Duration::from_secs(2),
    )
    .ok()
    .and_then(|v| v.first().and_then(DbusValue::as_u32))
    .unwrap_or(0)
}

#[cfg(target_os = "linux")]
fn open_remote_desktop_session(
    generation: uuid::Uuid,
    wayland_display: String,
    dbus_address: String,
    timeout: Duration,
) -> Result<CachedRemoteDesktop> {
    let mut conn = DbusConnection::connect_session()
        .map_err(|e| E::msg(missing_portal_msg(REMOTE_DESKTOP_IFACE, &e.to_string())))?;
    let rd_version = check_portal_interface(&mut conn, REMOTE_DESKTOP_IFACE)?;
    let supported_persist = query_supported_persist_modes(&mut conn);

    // 1. CreateSession
    let create_tok = make_token("osminiai_rd_create");
    let session_tok = make_token("osminiai_rd_sess");
    let fallback_session_path = format!(
        "/org/freedesktop/portal/desktop/session/{}/{session_tok}",
        conn.sender_token()
    );
    let create_opts = DbusValue::dict_sv(vec![
        ("handle_token", DbusValue::String(create_tok.clone())),
        ("session_handle_token", DbusValue::String(session_tok)),
    ]);
    let create_resp = portal_request(
        &mut conn,
        REMOTE_DESKTOP_IFACE,
        "CreateSession",
        &[create_opts],
        &create_tok,
        timeout,
    )?;
    let session_handle = extract_session_handle(&create_resp, &fallback_session_path)?;

    let closed_rule = format!(
        "type='signal',interface='{SESSION_IFACE}',member='Closed',path='{session_handle}'"
    );
    let _ = conn.add_match(&closed_rule);

    // 2. SelectDevices (keyboard + pointer, persist_mode when supported)
    let select_tok = make_token("osminiai_rd_select");
    let mut select_entries = vec![
        ("handle_token", DbusValue::String(select_tok.clone())),
        ("types", DbusValue::Uint32(DEVICE_KEYBOARD_AND_POINTER)),
    ];
    if rd_version >= 2 || (supported_persist & PERSIST_APPLICATION) != 0 {
        select_entries.push(("persist_mode", DbusValue::Uint32(PERSIST_APPLICATION)));
    }
    let select_resp = portal_request(
        &mut conn,
        REMOTE_DESKTOP_IFACE,
        "SelectDevices",
        &[
            DbusValue::ObjectPath(session_handle.clone()),
            DbusValue::dict_sv(select_entries),
        ],
        &select_tok,
        timeout,
    )?;
    if select_resp.code != 0 {
        let _ = conn.call_method_raw(
            PORTAL_BUS,
            &session_handle,
            SESSION_IFACE,
            "Close",
            &[],
            Duration::from_secs(1),
        );
        return Err(E::msg(format!(
            "org.freedesktop.portal.RemoteDesktop SelectDevices failed (response code {})",
            select_resp.code
        )));
    }

    // 3. Start
    let start_tok = make_token("osminiai_rd_start");
    let start_opts = DbusValue::dict_sv(vec![
        ("handle_token", DbusValue::String(start_tok.clone())),
    ]);
    let start_resp = portal_request(
        &mut conn,
        REMOTE_DESKTOP_IFACE,
        "Start",
        &[
            DbusValue::ObjectPath(session_handle.clone()),
            DbusValue::String(String::new()),
            start_opts,
        ],
        &start_tok,
        timeout,
    )?;
    let start_info = match extract_start_info(&start_resp) {
        Ok(info) => info,
        Err(e) => {
            let _ = conn.call_method_raw(
                PORTAL_BUS,
                &session_handle,
                SESSION_IFACE,
                "Close",
                &[],
                Duration::from_secs(1),
            );
            return Err(e);
        }
    };

    let first_stream = start_info.streams.first();
    Ok(CachedRemoteDesktop {
        generation,
        wayland_display,
        dbus_address,
        conn,
        session_handle,
        stream_node_id: first_stream.map(|s| s.node_id),
        stream_size: first_stream.and_then(|s| s.size),
        last_pointer: None,
    })
}

#[cfg(target_os = "linux")]
enum NotifyError {
    SessionClosed(String),
    Other(DbusCallError),
}

#[cfg(target_os = "linux")]
fn classify_notify_err(err: DbusCallError) -> NotifyError {
    let lower_msg = err.message.to_ascii_lowercase();
    if err.error_name == "local.IoError"
        || err.error_name == "org.freedesktop.DBus.Error.UnknownObject"
        || ((err.error_name == "org.freedesktop.DBus.Error.AccessDenied"
            || err.error_name == "org.freedesktop.DBus.Error.InvalidArgs"
            || err.error_name == "org.freedesktop.DBus.Error.Failed")
            && lower_msg.contains("session"))
    {
        NotifyError::SessionClosed(err.to_string())
    } else {
        NotifyError::Other(err)
    }
}

#[cfg(target_os = "linux")]
fn notify_call(
    session: &mut CachedRemoteDesktop,
    member: &str,
    args: &[DbusValue],
) -> std::result::Result<(), NotifyError> {
    session
        .conn
        .call_method_raw(
            PORTAL_BUS,
            PORTAL_PATH,
            REMOTE_DESKTOP_IFACE,
            member,
            args,
            Duration::from_secs(5),
        )
        .map(|_| ())
        .map_err(classify_notify_err)
}

#[cfg(target_os = "linux")]
fn move_pointer(
    session: &mut CachedRemoteDesktop,
    x: i32,
    y: i32,
) -> std::result::Result<(), NotifyError> {
    let stream_id = session.stream_node_id.unwrap_or(0);
    let xf = f64::from(x);
    let yf = f64::from(y);
    let abs_args = vec![
        DbusValue::ObjectPath(session.session_handle.clone()),
        DbusValue::dict_sv(vec![]),
        DbusValue::Uint32(stream_id),
        DbusValue::Double(xf),
        DbusValue::Double(yf),
    ];
    match notify_call(session, "NotifyPointerMotionAbsolute", &abs_args) {
        Ok(()) => {
            session.last_pointer = Some((xf, yf));
            Ok(())
        }
        Err(NotifyError::SessionClosed(e)) => Err(NotifyError::SessionClosed(e)),
        Err(NotifyError::Other(_)) => {
            let (px, py) = session.last_pointer.unwrap_or((0.0, 0.0));
            let rel_args = vec![
                DbusValue::ObjectPath(session.session_handle.clone()),
                DbusValue::dict_sv(vec![]),
                DbusValue::Double(xf - px),
                DbusValue::Double(yf - py),
            ];
            notify_call(session, "NotifyPointerMotion", &rel_args)?;
            session.last_pointer = Some((xf, yf));
            Ok(())
        }
    }
}

#[cfg(target_os = "linux")]
fn press_and_release_button(
    session: &mut CachedRemoteDesktop,
    button: i32,
) -> std::result::Result<(), NotifyError> {
    let down = vec![
        DbusValue::ObjectPath(session.session_handle.clone()),
        DbusValue::dict_sv(vec![]),
        DbusValue::Int32(button),
        DbusValue::Uint32(STATE_PRESSED),
    ];
    let up = vec![
        DbusValue::ObjectPath(session.session_handle.clone()),
        DbusValue::dict_sv(vec![]),
        DbusValue::Int32(button),
        DbusValue::Uint32(STATE_RELEASED),
    ];
    notify_call(session, "NotifyPointerButton", &down)?;
    notify_call(session, "NotifyPointerButton", &up)
}

#[cfg(target_os = "linux")]
fn send_key_sequence(
    session: &mut CachedRemoteDesktop,
    member: &str,
    codes: &[i32],
) -> std::result::Result<(), NotifyError> {
    let mut pressed = Vec::with_capacity(codes.len());
    for &code in codes {
        let down = vec![
            DbusValue::ObjectPath(session.session_handle.clone()),
            DbusValue::dict_sv(vec![]),
            DbusValue::Int32(code),
            DbusValue::Uint32(STATE_PRESSED),
        ];
        if let Err(e) = notify_call(session, member, &down) {
            for &prev in pressed.iter().rev() {
                let up = vec![
                    DbusValue::ObjectPath(session.session_handle.clone()),
                    DbusValue::dict_sv(vec![]),
                    DbusValue::Int32(prev),
                    DbusValue::Uint32(STATE_RELEASED),
                ];
                let _ = notify_call(session, member, &up);
            }
            return Err(e);
        }
        pressed.push(code);
    }
    for &code in pressed.iter().rev() {
        let up = vec![
            DbusValue::ObjectPath(session.session_handle.clone()),
            DbusValue::dict_sv(vec![]),
            DbusValue::Int32(code),
            DbusValue::Uint32(STATE_RELEASED),
        ];
        notify_call(session, member, &up)?;
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn focus_sway_window(con_id: u64, target_hash: &str, apps: &[PathBuf]) -> Result<()> {
    let _ = run_swaymsg(&[&format!("[con_id={con_id}] focus")])?;
    for _ in 0..15 {
        let snap = sway_tree()?;
        if let Some(node) = snap.windows.iter().find(|n| n.con_id == con_id) {
            if node.focused {
                if let Some(w) = sway_node_to_window(node, apps)? {
                    if w.target == target_hash {
                        return Ok(());
                    }
                }
            }
        }
        thread::sleep(Duration::from_millis(40));
    }
    Err(blocked())
}

#[cfg(target_os = "linux")]
fn sway_target_still_focused(con_id: u64, target_hash: &str, apps: &[PathBuf]) -> bool {
    let Ok(snap) = sway_tree() else {
        return false;
    };
    snap.windows
        .iter()
        .find(|n| n.con_id == con_id && n.focused)
        .and_then(|n| sway_node_to_window(n, apps).ok().flatten())
        .is_some_and(|w| w.target == target_hash)
}

#[cfg(target_os = "linux")]
pub(super) fn input(op: &Operation, apps: &[PathBuf], permit: &super::Permit<'_>) -> Result<Value> {
    let target_id = op.target().ok_or_else(blocked)?;
    permit.run(|| Ok(()))?;

    let sway_target = if has_sway_ipc() {
        let snap = sway_tree()?;
        let w = snap
            .windows
            .iter()
            .filter_map(|n| sway_node_to_window(n, apps).ok().flatten())
            .find(|w| w.target == target_id)
            .ok_or_else(blocked)?;
        let con_id = parse_sway_window_id(&w.window_id).ok_or_else(blocked)?;
        if let Some((x, y)) = op.point() {
            if let Some(ob) = snap.output_bounds {
                if x < ob[0] || y < ob[1] || x >= ob[2] || y >= ob[3] {
                    return Err(blocked());
                }
            }
            if x < w.bounds[0] || x >= w.bounds[2] || y < w.bounds[1] || y >= w.bounds[3] {
                return Err(blocked());
            }
        }
        focus_sway_window(con_id, &w.target, apps)?;
        Some((con_id, w.target))
    } else {
        if target_id != PORTAL_TARGET_ID {
            return Err(E::msg(wayland_window_listing_unsupported_msg()));
        }
        if let Some((x, y)) = op.point() {
            if x < 0 || y < 0 {
                return Err(blocked());
            }
        }
        None
    };

    let wayland_display = std::env::var("WAYLAND_DISPLAY").unwrap_or_default();
    let dbus_address = std::env::var("DBUS_SESSION_BUS_ADDRESS").unwrap_or_default();

    let mut guard = CACHED_SESSION.lock();
    for attempt in 0..2 {
        permit.run(|| Ok(()))?;
        let remaining_secs = permit.expiry.saturating_sub(now()).clamp(1, 45);
        let needs_new = match guard.as_mut() {
            Some(s)
                if s.generation == permit.generation
                    && s.wayland_display == wayland_display
                    && s.dbus_address == dbus_address =>
            {
                s.conn.session_was_closed(&s.session_handle)
            }
            _ => true,
        };
        if needs_new {
            if let Some(mut old) = guard.take() {
                close_session_handle(&mut old);
            }
            let fresh = open_remote_desktop_session(
                permit.generation,
                wayland_display.clone(),
                dbus_address.clone(),
                Duration::from_secs(remaining_secs),
            )?;
            *guard = Some(fresh);
        }

        permit.run(|| Ok(()))?;
        if let Some((con_id, ref hash)) = sway_target {
            if !sway_target_still_focused(con_id, hash, apps) {
                return Err(blocked());
            }
        }

        let session = guard.as_mut().unwrap();
        let exec_res: std::result::Result<(), NotifyError> = (|| {
            if let Some((x, y)) = op.point() {
                if let Some((sw, sh)) = session.stream_size {
                    if x < 0 || y < 0 || x >= sw || y >= sh {
                        return Err(NotifyError::Other(DbusCallError {
                            error_name: "local.OutOfBounds".into(),
                            message: "coordinates out of Wayland stream bounds".into(),
                        }));
                    }
                }
                move_pointer(session, x, y)?;
                match op {
                    Operation::Click { .. } | Operation::Right { .. } => {
                        let btn = evdev_button(op).unwrap_or(BTN_LEFT);
                        press_and_release_button(session, btn)?;
                    }
                    Operation::Double { .. } => {
                        press_and_release_button(session, BTN_LEFT)?;
                        thread::sleep(Duration::from_millis(50));
                        press_and_release_button(session, BTN_LEFT)?;
                    }
                    Operation::Scroll { steps, .. } => {
                        let dy = scroll_axis_delta(*steps);
                        let axis_args = vec![
                            DbusValue::ObjectPath(session.session_handle.clone()),
                            DbusValue::dict_sv(vec![("finish", DbusValue::Bool(true))]),
                            DbusValue::Double(0.0),
                            DbusValue::Double(dy),
                        ];
                        notify_call(session, "NotifyPointerAxis", &axis_args)?;
                    }
                    _ => {}
                }
                return Ok(());
            }

            match op {
                Operation::Key { key, .. } => {
                    let syms = wayland_keysym_sequence(key).ok_or_else(|| {
                        NotifyError::Other(DbusCallError {
                            error_name: "local.UnsupportedKey".into(),
                            message: format!("unsupported desktop key: {key}"),
                        })
                    })?;
                    match send_key_sequence(session, "NotifyKeyboardKeysym", &syms) {
                        Ok(()) => Ok(()),
                        Err(NotifyError::SessionClosed(e)) => Err(NotifyError::SessionClosed(e)),
                        Err(NotifyError::Other(orig_err)) => {
                            if let Some(codes) = wayland_keycode_sequence(key) {
                                send_key_sequence(session, "NotifyKeyboardKeycode", &codes).map_err(
                                    |fallback_err| match fallback_err {
                                        NotifyError::SessionClosed(e) => {
                                            NotifyError::SessionClosed(e)
                                        }
                                        NotifyError::Other(_) => NotifyError::Other(orig_err),
                                    },
                                )
                            } else {
                                Err(NotifyError::Other(orig_err))
                            }
                        }
                    }
                }
                Operation::Type { text, .. } => {
                    let chars: Vec<char> = text.chars().collect();
                    for chunk in chars.chunks(32) {
                        if now() >= permit.expiry {
                            return Err(NotifyError::Other(DbusCallError {
                                error_name: "local.Expired".into(),
                                message: "input failed or only partially delivered".into(),
                            }));
                        }
                        if let Some((con_id, ref hash)) = sway_target {
                            if !sway_target_still_focused(con_id, hash, apps) {
                                return Err(NotifyError::Other(DbusCallError {
                                    error_name: "local.FocusLost".into(),
                                    message: "input failed or only partially delivered".into(),
                                }));
                            }
                        }
                        for &ch in chunk {
                            let Some(sym) = char_to_keysym(ch) else {
                                return Err(NotifyError::Other(DbusCallError {
                                    error_name: "local.UnsupportedChar".into(),
                                    message: "input failed or only partially delivered".into(),
                                }));
                            };
                            send_key_sequence(session, "NotifyKeyboardKeysym", &[sym])?;
                        }
                    }
                    Ok(())
                }
                _ => Ok(()),
            }
        })();

        match exec_res {
            Ok(()) => return Ok(json!({"type": "text", "text": "Input submitted"})),
            Err(NotifyError::SessionClosed(reason)) => {
                if let Some(mut dead) = guard.take() {
                    close_session_handle(&mut dead);
                }
                if attempt == 1 {
                    return Err(E::msg(format!(
                        "Wayland RemoteDesktop session closed unexpectedly: {reason}"
                    )));
                }
            }
            Err(NotifyError::Other(err)) => {
                if err.error_name == "local.OutOfBounds" {
                    return Err(blocked());
                }
                if err.error_name == "local.Expired" || err.error_name == "local.FocusLost" {
                    return Err(E::msg(err.message));
                }
                return Err(E::msg(format!(
                    "org.freedesktop.portal.RemoteDesktop input failed: {err}"
                )));
            }
        }
    }

    Err(blocked())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_file_uris_and_cleanup_scope() {
        assert_eq!(
            parse_file_uri("file:///tmp/screenshot-123.png").unwrap(),
            PathBuf::from("/tmp/screenshot-123.png")
        );
        assert_eq!(
            parse_file_uri("file://localhost/tmp/My%20Shot%20%231.png").unwrap(),
            PathBuf::from("/tmp/My Shot #1.png")
        );
        assert!(parse_file_uri("https://example.com/a.png").is_err());
        assert!(parse_file_uri("file://remote-host/tmp/a.png").is_err());
        assert!(parse_file_uri("file:///tmp/bad%00name.png").is_err());

        let temps = vec![PathBuf::from("/tmp"), PathBuf::from("/run/user/1000")];
        assert!(should_cleanup_screenshot_path(
            Path::new("/tmp/portal-shot.png"),
            &temps
        ));
        assert!(should_cleanup_screenshot_path(
            Path::new("/run/user/1000/shot.jpg"),
            &temps
        ));
        assert!(!should_cleanup_screenshot_path(
            Path::new("/home/alice/Pictures/Screenshot.png"),
            &temps
        ));
    }

    #[test]
    fn parses_portal_request_responses_handles_and_streams() {
        // Screenshot response
        let shot_body = vec![
            DbusValue::Uint32(0),
            DbusValue::dict_sv(vec![(
                "uri",
                DbusValue::String("file:///tmp/wayland-shot.png".into()),
            )]),
        ];
        let resp = parse_request_response(&shot_body).unwrap();
        assert_eq!(
            extract_screenshot_uri(&resp).unwrap(),
            "file:///tmp/wayland-shot.png"
        );

        let cancelled = PortalResponse {
            code: 1,
            results: BTreeMap::new(),
        };
        assert!(extract_screenshot_uri(&cancelled)
            .unwrap_err()
            .to_string()
            .contains("cancelled"));

        // CreateSession response (string handle + fallback)
        let create_body = vec![
            DbusValue::Uint32(0),
            DbusValue::dict_sv(vec![(
                "session_handle",
                DbusValue::String("/org/freedesktop/portal/desktop/session/1_42/s1".into()),
            )]),
        ];
        let create_resp = parse_request_response(&create_body).unwrap();
        assert_eq!(
            extract_session_handle(&create_resp, "/fallback").unwrap(),
            "/org/freedesktop/portal/desktop/session/1_42/s1"
        );
        let empty_ok = PortalResponse {
            code: 0,
            results: BTreeMap::new(),
        };
        assert_eq!(
            extract_session_handle(&empty_ok, "/org/freedesktop/portal/desktop/session/1_42/fb")
                .unwrap(),
            "/org/freedesktop/portal/desktop/session/1_42/fb"
        );

        // Start response with devices, restore_token, and streams
        let start_body = vec![
            DbusValue::Uint32(0),
            DbusValue::dict_sv(vec![
                ("devices", DbusValue::Uint32(3)),
                ("restore_token", DbusValue::String("tok-abc".into())),
                (
                    "streams",
                    DbusValue::Array(
                        "(ua{sv})".into(),
                        vec![DbusValue::Struct(vec![
                            DbusValue::Uint32(42),
                            DbusValue::dict_sv(vec![(
                                "size",
                                DbusValue::Struct(vec![
                                    DbusValue::Int32(1280),
                                    DbusValue::Int32(800),
                                ]),
                            )]),
                        ])],
                    ),
                ),
            ]),
        ];
        let start_resp = parse_request_response(&start_body).unwrap();
        let info = extract_start_info(&start_resp).unwrap();
        assert_eq!(info.devices, Some(3));
        assert_eq!(info.restore_token.as_deref(), Some("tok-abc"));
        assert_eq!(
            info.streams,
            vec![PortalStream {
                node_id: 42,
                size: Some((1280, 800)),
            }]
        );
    }

    #[test]
    fn maps_wayland_keys_chars_buttons_scroll_and_images() {
        for key in super::super::KEYS {
            assert!(
                wayland_keysym_sequence(key).is_some(),
                "missing Wayland keysym mapping for {key}"
            );
            assert!(
                wayland_keycode_sequence(key).is_some(),
                "missing Wayland keycode mapping for {key}"
            );
        }
        assert_eq!(wayland_keysym_sequence("Enter"), Some(vec![0xff0d]));
        assert_eq!(
            wayland_keysym_sequence("Ctrl+A"),
            Some(vec![XK_CONTROL_L, 0x0061])
        );
        assert_eq!(wayland_keysym_sequence("Win"), None);
        assert_eq!(wayland_keycode_sequence("Win"), None);

        assert_eq!(char_to_keysym('A'), Some(0x41));
        assert_eq!(char_to_keysym(' '), Some(0x20));
        assert_eq!(char_to_keysym('é'), Some(0xe9));
        assert_eq!(char_to_keysym('€'), Some(0x0100_20ac));
        assert_eq!(char_to_keysym('\n'), None);

        assert_eq!(
            evdev_button(&Operation::Click {
                target: "t".into(),
                x: 1,
                y: 2,
            }),
            Some(BTN_LEFT)
        );
        assert_eq!(
            evdev_button(&Operation::Right {
                target: "t".into(),
                x: 1,
                y: 2,
            }),
            Some(BTN_RIGHT)
        );
        assert_eq!(
            evdev_button(&Operation::Double {
                target: "t".into(),
                x: 1,
                y: 2,
            }),
            Some(BTN_LEFT)
        );
        assert_eq!(evdev_button(&Operation::Screenshot {}), None);

        assert_eq!(scroll_axis_delta(2), -30.0);
        assert_eq!(scroll_axis_delta(-3), 45.0);

        // PNG and JPEG detection/validation
        let mut png_bytes = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut png_bytes, 2, 2);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            let mut writer = enc.write_header().unwrap();
            writer.write_image_data(&[128u8; 16]).unwrap();
        }
        assert_eq!(detect_and_validate_image(&png_bytes).unwrap(), "image/png");
        let fake_jpeg = [0xffu8, 0xd8, 0xff, 0xe0, 0x00, 0x10, 0xff, 0xd9];
        assert_eq!(detect_and_validate_image(&fake_jpeg).unwrap(), "image/jpeg");
        assert!(detect_and_validate_image(b"not an image").is_err());
        assert!(validate_jpeg(&[0xff, 0xd8, 0xff, 0xe0]).is_err());

        // Clear plain-language error messages name portal interfaces.
        let missing = missing_portal_msg(SCREENSHOT_IFACE, "service unknown");
        assert!(missing.contains(SCREENSHOT_IFACE));
        assert!(missing.contains(PORTAL_BUS));
        let missing_rd = missing_portal_msg(REMOTE_DESKTOP_IFACE, "not exported");
        assert!(missing_rd.contains(REMOTE_DESKTOP_IFACE));
        assert!(missing_rd.contains(PORTAL_BUS));
        let unsupported = wayland_window_listing_unsupported_msg();
        assert!(unsupported.contains("xdg-desktop-portal"));
        assert!(unsupported.contains("Wayland"));
        assert!(unsupported.contains("X11"));
        assert!(unsupported.contains(PORTAL_TARGET_ID));
    }

    #[test]
    fn parses_sway_tree_windows_and_outputs() {
        let sample = r#"{
          "id": 1,
          "type": "root",
          "name": "root",
          "nodes": [
            {
              "id": 2,
              "type": "output",
              "name": "__i3",
              "nodes": [
                {
                  "id": 3,
                  "type": "workspace",
                  "name": "__i3_scratch",
                  "floating_nodes": [
                    {
                      "id": 99,
                      "type": "floating_con",
                      "pid": 7777,
                      "app_id": "gedit",
                      "name": "Scratchpad Window",
                      "visible": true,
                      "focused": false,
                      "rect": {"x": 0, "y": 0, "width": 300, "height": 200}
                    }
                  ]
                }
              ]
            },
            {
              "id": 4,
              "type": "output",
              "name": "HEADLESS-1",
              "active": true,
              "rect": {"x": 0, "y": 0, "width": 1280, "height": 800},
              "nodes": [
                {
                  "id": 5,
                  "type": "workspace",
                  "name": "1",
                  "nodes": [
                    {
                      "id": 10,
                      "type": "con",
                      "pid": 4321,
                      "app_id": "org.osminiai.WaylandTarget",
                      "name": "Wayland Desktop Target",
                      "visible": true,
                      "focused": true,
                      "rect": {"x": 10, "y": 20, "width": 600, "height": 400}
                    },
                    {
                      "id": 11,
                      "type": "con",
                      "pid": 5432,
                      "app_id": "foot",
                      "window_properties": {"class": "XTerm", "instance": "xterm"},
                      "name": "foot terminal",
                      "visible": true,
                      "focused": false,
                      "rect": {"x": 620, "y": 20, "width": 600, "height": 400}
                    }
                  ]
                }
              ]
            }
          ]
        }"#;
        let snap = parse_sway_tree(sample).unwrap();
        assert_eq!(snap.output_bounds, Some([0, 0, 1280, 800]));
        assert_eq!(snap.windows.len(), 2);
        assert_eq!(snap.windows[0].con_id, 10);
        assert_eq!(snap.windows[0].pid, 4321);
        assert_eq!(snap.windows[0].app_id, "org.osminiai.WaylandTarget");
        assert_eq!(snap.windows[0].name, "Wayland Desktop Target");
        assert_eq!(snap.windows[0].bounds, [10, 20, 610, 420]);
        assert!(snap.windows[0].focused);
        assert!(snap.windows[0].visible);
        assert_eq!(snap.windows[1].wm_class, "XTerm");
        assert_eq!(snap.windows[1].wm_instance, "xterm");
        assert_eq!(parse_sway_window_id("sway:10"), Some(10));
        assert_eq!(parse_sway_window_id("0x10"), None);
    }
}
