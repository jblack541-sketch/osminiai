//! Linux Wayland desktop control backend using `xdg-desktop-portal`
//! (`org.freedesktop.portal.Screenshot`, `org.freedesktop.portal.RemoteDesktop`,
//! and `org.freedesktop.portal.ScreenCast`), plus optional Sway IPC (`swaymsg`
//! when `SWAYSOCK` is set) for window listing and focus verification.

use super::{
    policy::Operation,
    wayland_dbus::DbusValue,
};
use crate::{OsMiniError as E, Result};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    fs,
    io::Write,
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
use serde_json::json;
#[cfg(target_os = "linux")]
use std::{
    io::ErrorKind,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

pub(super) const PORTAL_BUS: &str = "org.freedesktop.portal.Desktop";
#[cfg(target_os = "linux")]
pub(super) const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
pub(super) const SCREENSHOT_IFACE: &str = "org.freedesktop.portal.Screenshot";
pub(super) const REMOTE_DESKTOP_IFACE: &str = "org.freedesktop.portal.RemoteDesktop";
pub(super) const SCREENCAST_IFACE: &str = "org.freedesktop.portal.ScreenCast";
pub(super) const REQUEST_IFACE: &str = "org.freedesktop.portal.Request";
#[cfg(target_os = "linux")]
const SESSION_IFACE: &str = "org.freedesktop.portal.Session";

pub(super) const PORTAL_TARGET_ID: &str = "wayland-portal";

pub(super) const DEVICE_KEYBOARD: u32 = 1;
pub(super) const DEVICE_POINTER: u32 = 2;
pub(super) const DEVICE_KEYBOARD_AND_POINTER: u32 = DEVICE_KEYBOARD | DEVICE_POINTER;
pub(super) const PERSIST_REVOKED: u32 = 2;

pub(super) const SOURCE_TYPE_MONITOR: u32 = 1;
pub(super) const CURSOR_MODE_HIDDEN: u32 = 1;
pub(super) const CURSOR_MODE_EMBEDDED: u32 = 2;
pub(super) const CURSOR_MODE_METADATA: u32 = 4;

const PORTAL_TOKEN_FILE: &str = "wayland-portal-token.json";

#[derive(Debug, Default, Serialize, Deserialize)]
struct PortalTokenFile {
    restore_token: String,
}

static SAVED_RESTORE_TOKEN: Mutex<Option<(PathBuf, String)>> = Mutex::new(None);

pub(super) fn predicted_request_path(sender_token: &str, handle_token: &str) -> String {
    format!("/org/freedesktop/portal/desktop/request/{sender_token}/{handle_token}")
}

pub(super) fn request_response_match_rule(request_path: &str) -> String {
    format!(
        "type='signal',sender='{PORTAL_BUS}',interface='{REQUEST_IFACE}',member='Response',path='{request_path}'"
    )
}

pub(super) fn build_select_devices_options(
    handle_token: &str,
    rd_version: u32,
    available_device_types: u32,
    restore_token: Option<&str>,
) -> DbusValue {
    let requested = if available_device_types == 0 {
        DEVICE_KEYBOARD_AND_POINTER
    } else {
        let masked = available_device_types & DEVICE_KEYBOARD_AND_POINTER;
        if masked != 0 {
            masked
        } else {
            DEVICE_KEYBOARD_AND_POINTER
        }
    };
    let mut entries = vec![
        ("handle_token", DbusValue::String(handle_token.to_owned())),
        ("types", DbusValue::Uint32(requested)),
    ];
    if rd_version >= 2 {
        entries.push(("persist_mode", DbusValue::Uint32(PERSIST_REVOKED)));
        if let Some(tok) = restore_token.map(str::trim).filter(|s| !s.is_empty()) {
            entries.push(("restore_token", DbusValue::String(tok.to_owned())));
        }
    }
    DbusValue::dict_sv(entries)
}

/// Builds `org.freedesktop.portal.ScreenCast.SelectSources` options for a
/// combined RemoteDesktop + ScreenCast session.
///
/// Per the xdg-desktop-portal spec (and enforced in xdg-desktop-portal 1.18+
/// `src/screen-cast.c`), persistence for combined RemoteDesktop + ScreenCast
/// sessions is managed exclusively via `RemoteDesktop.SelectDevices` — passing
/// `persist_mode` or `restore_token` to `ScreenCast.SelectSources` on a
/// RemoteDesktop session is rejected with InvalidArgument.
pub(super) fn build_select_sources_options(
    handle_token: &str,
    sc_version: u32,
    available_source_types: u32,
    available_cursor_modes: u32,
) -> DbusValue {
    let source_types = if available_source_types == 0
        || (available_source_types & SOURCE_TYPE_MONITOR) != 0
    {
        SOURCE_TYPE_MONITOR
    } else {
        available_source_types
    };
    let mut entries = vec![
        ("handle_token", DbusValue::String(handle_token.to_owned())),
        ("types", DbusValue::Uint32(source_types)),
        ("multiple", DbusValue::Bool(false)),
    ];
    if sc_version >= 2 {
        let cursor_mode = if available_cursor_modes == 0
            || (available_cursor_modes & CURSOR_MODE_EMBEDDED) != 0
        {
            Some(CURSOR_MODE_EMBEDDED)
        } else if (available_cursor_modes & CURSOR_MODE_HIDDEN) != 0 {
            Some(CURSOR_MODE_HIDDEN)
        } else if (available_cursor_modes & CURSOR_MODE_METADATA) != 0 {
            Some(CURSOR_MODE_METADATA)
        } else {
            None
        };
        if let Some(mode) = cursor_mode {
            entries.push(("cursor_mode", DbusValue::Uint32(mode)));
        }
    }
    DbusValue::dict_sv(entries)
}

pub(super) fn load_restore_token(home: &Path) -> Option<String> {
    let root = home.canonicalize().unwrap_or_else(|_| home.to_path_buf());
    {
        let guard = SAVED_RESTORE_TOKEN.lock();
        if let Some((ref cached_home, ref tok)) = *guard {
            if cached_home == &root && !tok.trim().is_empty() {
                return Some(tok.clone());
            }
        }
    }
    let path = crate::host::checked(&root, Path::new(PORTAL_TOKEN_FILE)).ok()?;
    let bytes = fs::read(&path).ok()?;
    let parsed: PortalTokenFile = serde_json::from_slice(&bytes).ok()?;
    let tok = parsed.restore_token.trim().to_owned();
    if tok.is_empty() {
        return None;
    }
    *SAVED_RESTORE_TOKEN.lock() = Some((root, tok.clone()));
    Some(tok)
}

pub(super) fn save_restore_token(home: &Path, token: Option<&str>) {
    let root = home.canonicalize().unwrap_or_else(|_| home.to_path_buf());
    let clean = token.map(str::trim).filter(|s| !s.is_empty());
    {
        let mut guard = SAVED_RESTORE_TOKEN.lock();
        match clean {
            Some(tok) => *guard = Some((root.clone(), tok.to_owned())),
            None => {
                if guard.as_ref().is_some_and(|(h, _)| h == &root) {
                    *guard = None;
                }
            }
        }
    }
    let Ok(path) = crate::host::checked(&root, Path::new(PORTAL_TOKEN_FILE)) else {
        return;
    };
    match clean {
        Some(tok) => {
            if let Ok(mut tmp) = tempfile::NamedTempFile::new_in(&root) {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = tmp
                        .as_file()
                        .set_permissions(fs::Permissions::from_mode(0o600));
                }
                if let Ok(payload) = serde_json::to_vec_pretty(&PortalTokenFile {
                    restore_token: tok.to_owned(),
                }) {
                    if tmp.write_all(&payload).is_ok() {
                        let _ = tmp.persist(&path);
                    }
                }
            }
        }
        None => {
            let _ = fs::remove_file(&path);
        }
    }
}

pub(super) const BTN_LEFT: i32 = 0x110;
pub(super) const BTN_RIGHT: i32 = 0x111;

#[cfg(target_os = "linux")]
const STATE_RELEASED: u32 = 0;
#[cfg(target_os = "linux")]
const STATE_PRESSED: u32 = 1;

#[cfg(target_os = "linux")]
const POST_START_SETTLE: Duration = Duration::from_millis(200);
#[cfg(target_os = "linux")]
const POST_KEYBOARD_WARMUP_SETTLE: Duration = Duration::from_millis(180);
#[cfg(target_os = "linux")]
const INTER_KEY_DELAY: Duration = Duration::from_millis(10);
#[cfg(target_os = "linux")]
const POST_INPUT_SETTLE: Duration = Duration::from_millis(120);

const XK_CONTROL_L: i32 = 0xffe3;
#[cfg(target_os = "linux")]
const XK_SHIFT_L: i32 = 0xffe1;
const KEY_LEFTCTRL: i32 = 29;
const KEY_LEFTSHIFT: i32 = 42;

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
    pub position: Option<(i32, i32)>,
    pub size: Option<(i32, i32)>,
    #[cfg_attr(not(test), allow(dead_code))]
    pub source_type: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct StartInfo {
    #[cfg_attr(not(test), allow(dead_code))]
    pub devices: Option<u32>,
    pub streams: Vec<PortalStream>,
    pub restore_token: Option<String>,
}

fn parse_i32_pair(val: &DbusValue, require_positive: bool) -> Option<(i32, i32)> {
    let DbusValue::Struct(dims) = val.unwrap_variant() else {
        return None;
    };
    let a = dims
        .first()
        .and_then(|v| v.as_i32().or_else(|| v.as_u32().and_then(|u| i32::try_from(u).ok())))?;
    let b = dims
        .get(1)
        .and_then(|v| v.as_i32().or_else(|| v.as_u32().and_then(|u| i32::try_from(u).ok())))?;
    if require_positive && (a <= 0 || b <= 0) {
        return None;
    }
    Some((a, b))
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
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let mut streams = Vec::new();
    if let Some(DbusValue::Array(_, entries)) = resp.results.get("streams").map(DbusValue::unwrap_variant) {
        for entry in entries {
            if let DbusValue::Struct(fields) = entry.unwrap_variant() {
                if let Some(node_id) = fields.first().and_then(DbusValue::as_u32) {
                    let props = fields.get(1).and_then(DbusValue::as_dict_sv);
                    let position = props
                        .as_ref()
                        .and_then(|p| p.get("position"))
                        .and_then(|v| parse_i32_pair(v, false));
                    let size = props
                        .as_ref()
                        .and_then(|p| p.get("size"))
                        .and_then(|v| parse_i32_pair(v, true));
                    let source_type = props
                        .as_ref()
                        .and_then(|p| p.get("source_type"))
                        .and_then(DbusValue::as_u32);
                    streams.push(PortalStream {
                        node_id,
                        position,
                        size,
                        source_type,
                    });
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

/// Maps global logical coordinates `(x, y)` to `(stream_node_id, local_x, local_y)`
/// using the streams returned by `RemoteDesktop.Start`.
///
/// Returns `Ok(None)` when `streams` is empty so callers never fabricate stream
/// id `0`, and `Err(())` when all streams report bounds that exclude `(x, y)`.
pub(super) fn resolve_pointer_stream(
    streams: &[PortalStream],
    x: i32,
    y: i32,
) -> std::result::Result<Option<(u32, f64, f64)>, ()> {
    if streams.is_empty() {
        return Ok(None);
    }
    for stream in streams {
        let (px, py) = stream.position.unwrap_or((0, 0));
        if let Some((sw, sh)) = stream.size {
            let max_x = px.saturating_add(sw);
            let max_y = py.saturating_add(sh);
            if x >= px && x < max_x && y >= py && y < max_y {
                return Ok(Some((
                    stream.node_id,
                    f64::from(x - px),
                    f64::from(y - py),
                )));
            }
        }
    }
    for stream in streams {
        if stream.size.is_none() {
            let (px, py) = stream.position.unwrap_or((0, 0));
            if x >= px && y >= py {
                return Ok(Some((
                    stream.node_id,
                    f64::from(x - px),
                    f64::from(y - py),
                )));
            }
        }
    }
    Err(())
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

/// Maps printable US-ASCII characters to Linux evdev keycode sequence(s) for
/// `org.freedesktop.portal.RemoteDesktop.NotifyKeyboardKeycode` fallback.
pub(super) fn char_to_keycode_sequence(ch: char) -> Option<Vec<i32>> {
    let (shifted, code) = match ch {
        ' ' => (false, 57),
        '1' => (false, 2),
        '!' => (true, 2),
        '2' => (false, 3),
        '@' => (true, 3),
        '3' => (false, 4),
        '#' => (true, 4),
        '4' => (false, 5),
        '$' => (true, 5),
        '5' => (false, 6),
        '%' => (true, 6),
        '6' => (false, 7),
        '^' => (true, 7),
        '7' => (false, 8),
        '&' => (true, 8),
        '8' => (false, 9),
        '*' => (true, 9),
        '9' => (false, 10),
        '(' => (true, 10),
        '0' => (false, 11),
        ')' => (true, 11),
        '-' => (false, 12),
        '_' => (true, 12),
        '=' => (false, 13),
        '+' => (true, 13),
        'q' => (false, 16),
        'Q' => (true, 16),
        'w' => (false, 17),
        'W' => (true, 17),
        'e' => (false, 18),
        'E' => (true, 18),
        'r' => (false, 19),
        'R' => (true, 19),
        't' => (false, 20),
        'T' => (true, 20),
        'y' => (false, 21),
        'Y' => (true, 21),
        'u' => (false, 22),
        'U' => (true, 22),
        'i' => (false, 23),
        'I' => (true, 23),
        'o' => (false, 24),
        'O' => (true, 24),
        'p' => (false, 25),
        'P' => (true, 25),
        '[' => (false, 26),
        '{' => (true, 26),
        ']' => (false, 27),
        '}' => (true, 27),
        'a' => (false, 30),
        'A' => (true, 30),
        's' => (false, 31),
        'S' => (true, 31),
        'd' => (false, 32),
        'D' => (true, 32),
        'f' => (false, 33),
        'F' => (true, 33),
        'g' => (false, 34),
        'G' => (true, 34),
        'h' => (false, 35),
        'H' => (true, 35),
        'j' => (false, 36),
        'J' => (true, 36),
        'k' => (false, 37),
        'K' => (true, 37),
        'l' => (false, 38),
        'L' => (true, 38),
        ';' => (false, 39),
        ':' => (true, 39),
        '\'' => (false, 40),
        '"' => (true, 40),
        '`' => (false, 41),
        '~' => (true, 41),
        '\\' => (false, 43),
        '|' => (true, 43),
        'z' => (false, 44),
        'Z' => (true, 44),
        'x' => (false, 45),
        'X' => (true, 45),
        'c' => (false, 46),
        'C' => (true, 46),
        'v' => (false, 47),
        'V' => (true, 47),
        'b' => (false, 48),
        'B' => (true, 48),
        'n' => (false, 49),
        'N' => (true, 49),
        'm' => (false, 50),
        'M' => (true, 50),
        ',' => (false, 51),
        '<' => (true, 51),
        '.' => (false, 52),
        '>' => (true, 52),
        '/' => (false, 53),
        '?' => (true, 53),
        _ => return None,
    };
    Some(if shifted {
        vec![KEY_LEFTSHIFT, code]
    } else {
        vec![code]
    })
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
    let expected_path = predicted_request_path(&conn.sender_token(), handle_token);
    let expected_rule = request_response_match_rule(&expected_path);
    // Subscribe to the exact predicted Request::Response object path BEFORE
    // calling the portal method so fast responses cannot race ahead of our match.
    conn.add_match(&expected_rule)?;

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
            .filter(|s| s.starts_with('/'))
            .unwrap_or(&expected_path)
            .to_owned(),
        Err(err) => {
            conn.remove_match(&expected_rule);
            return Err(E::msg(format!(
                "xdg-desktop-portal {interface}.{method} failed: {err}"
            )));
        }
    };

    let mut extra_rule = None;
    if actual_path != expected_path {
        let r = request_response_match_rule(&actual_path);
        if conn.add_match(&r).is_ok() {
            extra_rule = Some(r);
        }
    }

    let sig_res = conn.wait_for_signal(timeout, |msg| {
        msg.interface.as_deref() == Some(REQUEST_IFACE)
            && msg.member.as_deref() == Some("Response")
            && (msg.path.as_deref() == Some(actual_path.as_str())
                || msg.path.as_deref() == Some(expected_path.as_str()))
    });
    if let Some(ref r) = extra_rule {
        conn.remove_match(r);
    }
    conn.remove_match(&expected_rule);
    let sig = match sig_res {
        Ok(sig) => sig,
        Err(err) => {
            // Dismiss any pending portal dialog cleanly on timeout/error.
            let _ = conn.call_method_raw(
                PORTAL_BUS,
                &actual_path,
                REQUEST_IFACE,
                "Close",
                &[],
                Duration::from_secs(1),
            );
            return Err(err);
        }
    };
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
    home: PathBuf,
    generation: uuid::Uuid,
    wayland_display: String,
    dbus_address: String,
    conn: DbusConnection,
    session_handle: String,
    closed_rule: String,
    streams: Vec<PortalStream>,
    last_pointer: Option<(f64, f64)>,
    last_input_at: Option<Instant>,
    keyboard_warmed_up: bool,
    closed: bool,
}

#[cfg(target_os = "linux")]
impl CachedRemoteDesktop {
    fn close(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        if let Some(last) = self.last_input_at {
            if let Some(rem) = POST_INPUT_SETTLE.checked_sub(last.elapsed()) {
                thread::sleep(rem);
            }
        }
        let _ = self.conn.call_method_raw(
            PORTAL_BUS,
            &self.session_handle,
            SESSION_IFACE,
            "Close",
            &[],
            Duration::from_secs(1),
        );
        if !self.closed_rule.is_empty() {
            self.conn.remove_match(&self.closed_rule);
        }
    }
}

#[cfg(target_os = "linux")]
impl Drop for CachedRemoteDesktop {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(target_os = "linux")]
static CACHED_SESSION: Mutex<Option<CachedRemoteDesktop>> = Mutex::new(None);

#[cfg(target_os = "linux")]
pub(super) fn close_cached_session() {
    let mut guard = CACHED_SESSION.lock();
    if let Some(mut session) = guard.take() {
        session.close();
    }
}

#[cfg(target_os = "linux")]
fn close_raw_session(conn: &mut DbusConnection, session_handle: &str, closed_rule: &str) {
    let _ = conn.call_method_raw(
        PORTAL_BUS,
        session_handle,
        SESSION_IFACE,
        "Close",
        &[],
        Duration::from_secs(1),
    );
    if !closed_rule.is_empty() {
        conn.remove_match(closed_rule);
    }
}

#[cfg(target_os = "linux")]
fn query_portal_u32_prop(conn: &mut DbusConnection, interface: &str, prop: &str) -> u32 {
    conn.call_method_raw(
        PORTAL_BUS,
        PORTAL_PATH,
        "org.freedesktop.DBus.Properties",
        "Get",
        &[
            DbusValue::String(interface.to_owned()),
            DbusValue::String(prop.to_owned()),
        ],
        Duration::from_secs(2),
    )
    .ok()
    .and_then(|v| v.first().and_then(DbusValue::as_u32))
    .unwrap_or(0)
}

#[cfg(target_os = "linux")]
fn open_remote_desktop_session(
    home: &Path,
    generation: uuid::Uuid,
    wayland_display: String,
    dbus_address: String,
    timeout: Duration,
) -> Result<CachedRemoteDesktop> {
    let mut conn = DbusConnection::connect_session()
        .map_err(|e| E::msg(missing_portal_msg(REMOTE_DESKTOP_IFACE, &e.to_string())))?;
    let rd_version = check_portal_interface(&mut conn, REMOTE_DESKTOP_IFACE)?;
    let available_devices = query_portal_u32_prop(&mut conn, REMOTE_DESKTOP_IFACE, "AvailableDeviceTypes");

    // 1. RemoteDesktop.CreateSession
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
        "type='signal',sender='{PORTAL_BUS}',interface='{SESSION_IFACE}',member='Closed',path='{session_handle}'"
    );
    let _ = conn.add_match(&closed_rule);

    // 2. RemoteDesktop.SelectDevices (keyboard + pointer, persist_mode=2, saved restore_token)
    let saved_token = load_restore_token(home);
    let select_tok = make_token("osminiai_rd_select");
    let select_opts = build_select_devices_options(
        &select_tok,
        rd_version,
        available_devices,
        saved_token.as_deref(),
    );
    let select_resp = match portal_request(
        &mut conn,
        REMOTE_DESKTOP_IFACE,
        "SelectDevices",
        &[DbusValue::ObjectPath(session_handle.clone()), select_opts],
        &select_tok,
        timeout,
    ) {
        Ok(resp) => resp,
        Err(err) => {
            if saved_token.is_some() {
                save_restore_token(home, None);
            }
            close_raw_session(&mut conn, &session_handle, &closed_rule);
            return Err(err);
        }
    };
    if select_resp.code != 0 {
        if saved_token.is_some() {
            save_restore_token(home, None);
        }
        close_raw_session(&mut conn, &session_handle, &closed_rule);
        return Err(E::msg(format!(
            "org.freedesktop.portal.RemoteDesktop SelectDevices failed (response code {})",
            select_resp.code
        )));
    }

    // 3. ScreenCast.SelectSources on the SAME session_handle BEFORE RemoteDesktop.Start
    // so the portal returns stream node_id + logical size/position for NotifyPointerMotionAbsolute.
    if let Ok(sc_version) = check_portal_interface(&mut conn, SCREENCAST_IFACE) {
        let available_sources =
            query_portal_u32_prop(&mut conn, SCREENCAST_IFACE, "AvailableSourceTypes");
        let available_cursors =
            query_portal_u32_prop(&mut conn, SCREENCAST_IFACE, "AvailableCursorModes");
        let sources_tok = make_token("osminiai_sc_sources");
        let sources_opts = build_select_sources_options(
            &sources_tok,
            sc_version,
            available_sources,
            available_cursors,
        );
        let sources_resp = match portal_request(
            &mut conn,
            SCREENCAST_IFACE,
            "SelectSources",
            &[DbusValue::ObjectPath(session_handle.clone()), sources_opts],
            &sources_tok,
            timeout,
        ) {
            Ok(resp) => resp,
            Err(err) => {
                close_raw_session(&mut conn, &session_handle, &closed_rule);
                return Err(err);
            }
        };
        if sources_resp.code != 0 {
            close_raw_session(&mut conn, &session_handle, &closed_rule);
            return Err(E::msg(format!(
                "org.freedesktop.portal.ScreenCast SelectSources failed (response code {})",
                sources_resp.code
            )));
        }
    }

    // 4. RemoteDesktop.Start
    let start_tok = make_token("osminiai_rd_start");
    let start_opts = DbusValue::dict_sv(vec![
        ("handle_token", DbusValue::String(start_tok.clone())),
    ]);
    let start_resp = match portal_request(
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
    ) {
        Ok(resp) => resp,
        Err(err) => {
            close_raw_session(&mut conn, &session_handle, &closed_rule);
            return Err(err);
        }
    };
    let start_info = match extract_start_info(&start_resp) {
        Ok(info) => info,
        Err(e) => {
            close_raw_session(&mut conn, &session_handle, &closed_rule);
            return Err(e);
        }
    };

    // Restore tokens are single-use: save the replacement token if provided,
    // otherwise clear any stale token we just consumed.
    if let Some(ref new_tok) = start_info.restore_token {
        save_restore_token(home, Some(new_tok));
    } else if saved_token.is_some() {
        save_restore_token(home, None);
    }

    // Give the compositor/portal backend a brief moment to finish initializing
    // its virtual keyboard/pointer devices before sending Notify* calls.
    thread::sleep(POST_START_SETTLE);

    let home_canon = home.canonicalize().unwrap_or_else(|_| home.to_path_buf());
    Ok(CachedRemoteDesktop {
        home: home_canon,
        generation,
        wayland_display,
        dbus_address,
        conn,
        session_handle,
        closed_rule,
        streams: start_info.streams,
        last_pointer: None,
        last_input_at: None,
        keyboard_warmed_up: false,
        closed: false,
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
        .map(|_| {
            session.last_input_at = Some(Instant::now());
        })
        .map_err(classify_notify_err)
}

#[cfg(target_os = "linux")]
fn move_pointer_relative(
    session: &mut CachedRemoteDesktop,
    xf: f64,
    yf: f64,
) -> std::result::Result<(), NotifyError> {
    let (px, py) = match session.last_pointer {
        Some(pos) => pos,
        None => {
            // Anchor an unknown virtual cursor position to logical (0, 0)
            // before applying the first relative offset when no ScreenCast
            // stream is available for NotifyPointerMotionAbsolute.
            let anchor_args = vec![
                DbusValue::ObjectPath(session.session_handle.clone()),
                DbusValue::dict_sv(vec![]),
                DbusValue::Double(-10_000.0),
                DbusValue::Double(-10_000.0),
            ];
            notify_call(session, "NotifyPointerMotion", &anchor_args)?;
            thread::sleep(INTER_KEY_DELAY);
            (0.0, 0.0)
        }
    };
    let rel_args = vec![
        DbusValue::ObjectPath(session.session_handle.clone()),
        DbusValue::dict_sv(vec![]),
        DbusValue::Double(xf - px),
        DbusValue::Double(yf - py),
    ];
    notify_call(session, "NotifyPointerMotion", &rel_args)?;
    session.last_pointer = Some((xf, yf));
    thread::sleep(INTER_KEY_DELAY);
    Ok(())
}

#[cfg(target_os = "linux")]
fn move_pointer(
    session: &mut CachedRemoteDesktop,
    x: i32,
    y: i32,
) -> std::result::Result<(), NotifyError> {
    let xf = f64::from(x);
    let yf = f64::from(y);
    match resolve_pointer_stream(&session.streams, x, y) {
        Err(()) => Err(NotifyError::Other(DbusCallError {
            error_name: "local.OutOfBounds".into(),
            message: "coordinates out of Wayland stream bounds".into(),
        })),
        Ok(Some((stream_id, lx, ly))) => {
            let abs_args = vec![
                DbusValue::ObjectPath(session.session_handle.clone()),
                DbusValue::dict_sv(vec![]),
                DbusValue::Uint32(stream_id),
                DbusValue::Double(lx),
                DbusValue::Double(ly),
            ];
            match notify_call(session, "NotifyPointerMotionAbsolute", &abs_args) {
                Ok(()) => {
                    session.last_pointer = Some((xf, yf));
                    thread::sleep(INTER_KEY_DELAY);
                    Ok(())
                }
                Err(NotifyError::SessionClosed(e)) => Err(NotifyError::SessionClosed(e)),
                Err(NotifyError::Other(_)) => move_pointer_relative(session, xf, yf),
            }
        }
        Ok(None) => {
            // Portal returned no ScreenCast streams: never fabricate stream id 0.
            move_pointer_relative(session, xf, yf)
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
    thread::sleep(INTER_KEY_DELAY);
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
        thread::sleep(INTER_KEY_DELAY);
    }
    for &code in pressed.iter().rev() {
        let up = vec![
            DbusValue::ObjectPath(session.session_handle.clone()),
            DbusValue::dict_sv(vec![]),
            DbusValue::Int32(code),
            DbusValue::Uint32(STATE_RELEASED),
        ];
        notify_call(session, member, &up)?;
        thread::sleep(INTER_KEY_DELAY);
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn warmup_virtual_keyboard(
    session: &mut CachedRemoteDesktop,
) -> std::result::Result<(), NotifyError> {
    if session.keyboard_warmed_up {
        return Ok(());
    }
    // Tap Left Shift (evdev KEY_LEFTSHIFT=42, falling back to XK_Shift_L=0xffe1
    // only if NotifyKeyboardKeycode is unsupported) once per session so the
    // compositor/portal finishes initializing its virtual keyboard and
    // wl_keyboard/XKB state before the first real character without inserting
    // any text into the target window.
    match send_key_sequence(session, "NotifyKeyboardKeycode", &[KEY_LEFTSHIFT]) {
        Ok(()) => {}
        Err(NotifyError::SessionClosed(e)) => return Err(NotifyError::SessionClosed(e)),
        Err(NotifyError::Other(_)) => {
            match send_key_sequence(session, "NotifyKeyboardKeysym", &[XK_SHIFT_L]) {
                Ok(()) | Err(NotifyError::Other(_)) => {}
                Err(NotifyError::SessionClosed(e)) => {
                    return Err(NotifyError::SessionClosed(e));
                }
            }
        }
    }
    thread::sleep(POST_KEYBOARD_WARMUP_SETTLE);
    session.keyboard_warmed_up = true;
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
    let home_canon = permit
        .home
        .canonicalize()
        .unwrap_or_else(|_| permit.home.to_path_buf());

    let mut guard = CACHED_SESSION.lock();
    for attempt in 0..2 {
        permit.run(|| Ok(()))?;
        let remaining_secs = permit.expiry.saturating_sub(now()).clamp(1, 45);
        let needs_new = match guard.as_mut() {
            Some(s)
                if s.home == home_canon
                    && s.generation == permit.generation
                    && s.wayland_display == wayland_display
                    && s.dbus_address == dbus_address =>
            {
                s.conn.session_was_closed(&s.session_handle)
            }
            _ => true,
        };
        if needs_new {
            if let Some(mut old) = guard.take() {
                old.close();
            }
            let fresh = open_remote_desktop_session(
                permit.home,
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
                    warmup_virtual_keyboard(session)?;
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
                    warmup_virtual_keyboard(session)?;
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
                            match send_key_sequence(session, "NotifyKeyboardKeysym", &[sym]) {
                                Ok(()) => {}
                                Err(NotifyError::SessionClosed(e)) => {
                                    return Err(NotifyError::SessionClosed(e))
                                }
                                Err(NotifyError::Other(orig_err)) => {
                                    if let Some(codes) = char_to_keycode_sequence(ch) {
                                        send_key_sequence(
                                            session,
                                            "NotifyKeyboardKeycode",
                                            &codes,
                                        )
                                        .map_err(|fallback_err| match fallback_err {
                                            NotifyError::SessionClosed(e) => {
                                                NotifyError::SessionClosed(e)
                                            }
                                            NotifyError::Other(_) => NotifyError::Other(orig_err),
                                        })?;
                                    } else {
                                        return Err(NotifyError::Other(orig_err));
                                    }
                                }
                            }
                        }
                    }
                    Ok(())
                }
                _ => Ok(()),
            }
        })();

        match exec_res {
            Ok(()) => {
                // Allow xdg-desktop-portal and the compositor (e.g. Mutter) to
                // flush queued virtual keyboard/pointer events to the focused
                // Wayland client before returning or closing the session.
                thread::sleep(POST_INPUT_SETTLE);
                return Ok(json!({"type": "text", "text": "Input submitted"}));
            }
            Err(NotifyError::SessionClosed(reason)) => {
                if let Some(mut dead) = guard.take() {
                    dead.close();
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

        // Start response with devices, restore_token, and streams (position + size + source_type)
        let start_body = vec![
            DbusValue::Uint32(0),
            DbusValue::dict_sv(vec![
                ("devices", DbusValue::Uint32(3)),
                ("restore_token", DbusValue::String("tok-abc".into())),
                (
                    "streams",
                    DbusValue::Array(
                        "(ua{sv})".into(),
                        vec![
                            DbusValue::Struct(vec![
                                DbusValue::Uint32(42),
                                DbusValue::dict_sv(vec![
                                    (
                                        "position",
                                        DbusValue::Struct(vec![
                                            DbusValue::Int32(0),
                                            DbusValue::Int32(0),
                                        ]),
                                    ),
                                    (
                                        "size",
                                        DbusValue::Struct(vec![
                                            DbusValue::Int32(1280),
                                            DbusValue::Int32(800),
                                        ]),
                                    ),
                                    ("source_type", DbusValue::Uint32(SOURCE_TYPE_MONITOR)),
                                ]),
                            ]),
                            DbusValue::Struct(vec![
                                DbusValue::Uint32(99),
                                DbusValue::dict_sv(vec![
                                    (
                                        "position",
                                        DbusValue::Struct(vec![
                                            DbusValue::Int32(1280),
                                            DbusValue::Int32(0),
                                        ]),
                                    ),
                                    (
                                        "size",
                                        DbusValue::Struct(vec![
                                            DbusValue::Int32(1920),
                                            DbusValue::Int32(1080),
                                        ]),
                                    ),
                                    ("source_type", DbusValue::Uint32(SOURCE_TYPE_MONITOR)),
                                ]),
                            ]),
                        ],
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
            vec![
                PortalStream {
                    node_id: 42,
                    position: Some((0, 0)),
                    size: Some((1280, 800)),
                    source_type: Some(SOURCE_TYPE_MONITOR),
                },
                PortalStream {
                    node_id: 99,
                    position: Some((1280, 0)),
                    size: Some((1920, 1080)),
                    source_type: Some(SOURCE_TYPE_MONITOR),
                },
            ]
        );

        // Stream coordinate mapping (single + multi-monitor + out of bounds + empty)
        assert_eq!(
            resolve_pointer_stream(&info.streams, 300, 200),
            Ok(Some((42, 300.0, 200.0)))
        );
        assert_eq!(
            resolve_pointer_stream(&info.streams, 1380, 150),
            Ok(Some((99, 100.0, 150.0)))
        );
        assert_eq!(resolve_pointer_stream(&info.streams, 4000, 100), Err(()));
        assert_eq!(resolve_pointer_stream(&[], 100, 100), Ok(None));
    }

    #[test]
    fn builds_spec_compliant_portal_match_rules_options_and_restore_tokens() {
        assert_eq!(SCREENCAST_IFACE, "org.freedesktop.portal.ScreenCast");
        let path = predicted_request_path("1_42", "osminiai_req_1");
        assert_eq!(
            path,
            "/org/freedesktop/portal/desktop/request/1_42/osminiai_req_1"
        );
        let rule = request_response_match_rule(&path);
        assert!(rule.contains("type='signal'"));
        assert!(rule.contains("sender='org.freedesktop.portal.Desktop'"));
        assert!(rule.contains("interface='org.freedesktop.portal.Request'"));
        assert!(rule.contains("member='Response'"));
        assert!(rule.contains("path='/org/freedesktop/portal/desktop/request/1_42/osminiai_req_1'"));

        // SelectDevices options include persist_mode=2 and restore_token on v2+
        let dev_opts = build_select_devices_options("tok_dev", 2, 7, Some("saved-tok-1"))
            .as_dict_sv()
            .unwrap();
        assert_eq!(dev_opts["handle_token"].as_str(), Some("tok_dev"));
        assert_eq!(dev_opts["types"].as_u32(), Some(DEVICE_KEYBOARD_AND_POINTER));
        assert_eq!(dev_opts["persist_mode"].as_u32(), Some(PERSIST_REVOKED));
        assert_eq!(dev_opts["restore_token"].as_str(), Some("saved-tok-1"));

        let dev_opts_v1 = build_select_devices_options("tok_v1", 1, 3, Some("ignored"))
            .as_dict_sv()
            .unwrap();
        assert!(!dev_opts_v1.contains_key("persist_mode"));
        assert!(!dev_opts_v1.contains_key("restore_token"));

        // ScreenCast.SelectSources on RemoteDesktop session MUST NOT pass persist_mode/restore_token
        let src_opts = build_select_sources_options("tok_src", 4, 3, 7)
            .as_dict_sv()
            .unwrap();
        assert_eq!(src_opts["handle_token"].as_str(), Some("tok_src"));
        assert_eq!(src_opts["types"].as_u32(), Some(SOURCE_TYPE_MONITOR));
        assert_eq!(src_opts["multiple"], DbusValue::Bool(false));
        assert_eq!(src_opts["cursor_mode"].as_u32(), Some(CURSOR_MODE_EMBEDDED));
        assert!(!src_opts.contains_key("persist_mode"));
        assert!(!src_opts.contains_key("restore_token"));

        // Fallback cursor mode when Embedded (2) is not advertised
        let src_hidden = build_select_sources_options("tok_h", 2, 1, CURSOR_MODE_HIDDEN)
            .as_dict_sv()
            .unwrap();
        assert_eq!(src_hidden["cursor_mode"].as_u32(), Some(CURSOR_MODE_HIDDEN));
        let src_meta = build_select_sources_options("tok_m", 2, 1, CURSOR_MODE_METADATA)
            .as_dict_sv()
            .unwrap();
        assert_eq!(src_meta["cursor_mode"].as_u32(), Some(CURSOR_MODE_METADATA));

        // Restore token disk + memory persistence under OSMINIAI_HOME
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(load_restore_token(dir.path()), None);
        save_restore_token(dir.path(), Some("restore-token-1"));
        assert_eq!(
            load_restore_token(dir.path()).as_deref(),
            Some("restore-token-1")
        );
        // Clear in-memory cache and verify reload from disk
        *SAVED_RESTORE_TOKEN.lock() = None;
        assert_eq!(
            load_restore_token(dir.path()).as_deref(),
            Some("restore-token-1")
        );
        // Replace with rotated token and then clear
        save_restore_token(dir.path(), Some("restore-token-2"));
        assert_eq!(
            load_restore_token(dir.path()).as_deref(),
            Some("restore-token-2")
        );
        save_restore_token(dir.path(), None);
        assert_eq!(load_restore_token(dir.path()), None);
        assert!(!dir.path().join(PORTAL_TOKEN_FILE).exists());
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

        assert_eq!(char_to_keycode_sequence('a'), Some(vec![30]));
        assert_eq!(char_to_keycode_sequence('A'), Some(vec![KEY_LEFTSHIFT, 30]));
        assert_eq!(char_to_keycode_sequence('R'), Some(vec![KEY_LEFTSHIFT, 19]));
        assert_eq!(char_to_keycode_sequence(' '), Some(vec![57]));
        assert_eq!(char_to_keycode_sequence('\n'), None);
        assert_eq!(char_to_keycode_sequence('€'), None);
        for cp in 0x20u8..=0x7eu8 {
            assert!(
                char_to_keycode_sequence(cp as char).is_some(),
                "missing evdev keycode mapping for ASCII 0x{cp:02x}"
            );
        }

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
