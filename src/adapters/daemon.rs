use crate::error::{OsMiniError, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn daemon_http_client() -> Result<&'static reqwest::Client> {
    static CLIENT: OnceLock<std::result::Result<reqwest::Client, String>> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            reqwest::Client::builder()
                .no_proxy()
                .build()
                .map_err(|e| e.to_string())
        })
        .as_ref()
        .map_err(|e| OsMiniError::Other(e.clone()))
}

pub const DAEMON_FILE: &str = "browser-daemon.json";
pub const DAEMON_SETTINGS_FILE: &str = "browser-settings.json";
pub const DEFAULT_DAEMON_IDLE_SECS: u64 = 300;
pub const DEFAULT_DAEMON_BIND: &str = "127.0.0.1:7421";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DaemonMeta {
    pub pid: u32,
    pub bind: String,
    #[serde(default)]
    pub started_at_ms: u64,
    #[serde(default = "default_idle")]
    pub idle_timeout_secs: u64,
}

fn default_idle() -> u64 {
    DEFAULT_DAEMON_IDLE_SECS
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct BrowserSettings {
    #[serde(default)]
    pub auto_daemon: bool,
}

pub fn daemon_path(home: &Path) -> PathBuf {
    home.join(DAEMON_FILE)
}

pub fn settings_path(home: &Path) -> PathBuf {
    home.join(DAEMON_SETTINGS_FILE)
}

pub fn load_daemon_meta(home: &Path) -> Option<DaemonMeta> {
    let text = std::fs::read_to_string(daemon_path(home)).ok()?;
    parse_daemon_meta(&text)
}

pub fn parse_daemon_meta(text: &str) -> Option<DaemonMeta> {
    let meta: DaemonMeta = serde_json::from_str(text).ok()?;
    if meta.pid == 0 || meta.bind.trim().is_empty() {
        return None;
    }
    Some(meta)
}

pub fn save_daemon_meta(home: &Path, meta: &DaemonMeta) -> Result<()> {
    std::fs::create_dir_all(home)?;
    std::fs::write(daemon_path(home), serde_json::to_string_pretty(meta)?)?;
    Ok(())
}

pub fn clear_daemon_meta(home: &Path) {
    let _ = std::fs::remove_file(daemon_path(home));
}

pub fn load_settings(home: &Path) -> BrowserSettings {
    let Ok(text) = std::fs::read_to_string(settings_path(home)) else {
        return BrowserSettings::default();
    };
    serde_json::from_str(&text).unwrap_or_default()
}

pub fn save_settings(home: &Path, settings: &BrowserSettings) -> Result<()> {
    std::fs::create_dir_all(home)?;
    std::fs::write(settings_path(home), serde_json::to_string_pretty(settings)?)?;
    Ok(())
}

pub fn daemon_requested(args: &Value, home: &Path) -> bool {
    if args.get("daemon").and_then(|v| v.as_bool()) == Some(true) {
        return true;
    }
    if args.get("auto_daemon").and_then(|v| v.as_bool()) == Some(true) {
        return true;
    }
    load_settings(home).auto_daemon
}

pub fn idle_timeout_secs(raw: Option<u64>) -> u64 {
    raw.unwrap_or(DEFAULT_DAEMON_IDLE_SECS).max(1)
}

pub fn pid_is_alive(pid: u32) -> bool {
    if pid == 0 || pid > i32::MAX as u32 {
        return false;
    }
    #[cfg(unix)]
    {
        // Signal zero checks existence without delivering a signal, including on macOS.
        (unsafe { libc::kill(pid as i32, 0) } == 0)
            || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
    #[cfg(windows)]
    {
        windows_pid_alive(pid)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = pid;
        false
    }
}

#[cfg(windows)]
fn windows_pid_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return false;
        }
        let mut code = 0u32;
        let ok = GetExitCodeProcess(handle, &mut code);
        CloseHandle(handle);
        ok != 0 && code == STILL_ACTIVE as u32
    }
}

pub async fn daemon_healthy(meta: &DaemonMeta) -> bool {
    if !pid_is_alive(meta.pid) {
        return false;
    }
    let url = format!("http://{}/health", meta.bind);
    let Ok(client) = daemon_http_client() else {
        return false;
    };
    match client
        .get(url)
        .timeout(Duration::from_millis(800))
        .send()
        .await
    {
        Ok(resp) => resp.status().is_success(),
        Err(_) => false,
    }
}

pub async fn ensure_daemon(home: &Path, idle_timeout_secs: u64) -> Result<DaemonMeta> {
    if let Some(meta) = load_daemon_meta(home) {
        if daemon_healthy(&meta).await {
            return Ok(meta);
        }
        clear_daemon_meta(home);
    }
    spawn_daemon(home, idle_timeout_secs).await
}

fn absolute_home(home: &Path) -> PathBuf {
    if home.is_absolute() {
        home.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(home))
            .unwrap_or_else(|_| home.to_path_buf())
    }
}

pub async fn spawn_daemon(home: &Path, idle_timeout_secs: u64) -> Result<DaemonMeta> {
    let abs_home = absolute_home(home);
    std::fs::create_dir_all(&abs_home)?;
    let bind = pick_bind().await?;
    let exe = std::env::current_exe()
        .map_err(|e| OsMiniError::Other(format!("cannot find osminiai binary: {e}")))?;
    spawn_detached(
        &exe,
        &abs_home,
        &[
            "--home".into(),
            dunce::simplified(&abs_home).display().to_string(),
            "--no-mini".into(),
            "--no-update-check".into(),
            "serve".into(),
            "--bind".into(),
            bind.clone(),
            "--idle-timeout-secs".into(),
            idle_timeout_secs.max(1).to_string(),
        ],
    )?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(18);
    loop {
        if health_ok(&bind).await {
            let pid = load_daemon_meta(home)
                .map(|m| m.pid)
                .filter(|pid| *pid != 0)
                .unwrap_or_else(std::process::id);
            // The child writes its own pid after boot; poll the file, then fall back
            // to probing /proc isn't needed because serve writes metadata itself.
            let meta = wait_for_meta(home, &bind, deadline)
                .await
                .unwrap_or(DaemonMeta {
                    pid,
                    bind: bind.clone(),
                    started_at_ms: now_ms(),
                    idle_timeout_secs: idle_timeout_secs.max(1),
                });
            if meta.pid == 0 || !daemon_healthy(&meta).await {
                if health_ok(&bind).await {
                    let mut filled = meta;
                    if filled.pid == 0 {
                        filled.pid = std::process::id();
                    }
                    save_daemon_meta(home, &filled)?;
                    return Ok(filled);
                }
            } else {
                return Ok(meta);
            }
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(OsMiniError::Other(
                "browser daemon did not become healthy".into(),
            ));
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
}

async fn wait_for_meta(
    home: &Path,
    bind: &str,
    deadline: tokio::time::Instant,
) -> Option<DaemonMeta> {
    loop {
        if let Some(meta) = load_daemon_meta(home) {
            if meta.bind == bind && pid_is_alive(meta.pid) {
                return Some(meta);
            }
        }
        if tokio::time::Instant::now() >= deadline {
            return load_daemon_meta(home);
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
}

pub fn write_running_meta(home: &Path, bind: &str, idle_timeout_secs: u64) -> Result<DaemonMeta> {
    let meta = DaemonMeta {
        pid: std::process::id(),
        bind: bind.to_string(),
        started_at_ms: now_ms(),
        idle_timeout_secs: idle_timeout_secs.max(1),
    };
    save_daemon_meta(home, &meta)?;
    Ok(meta)
}

pub async fn stop_daemon(home: &Path) -> Result<Value> {
    let Some(meta) = load_daemon_meta(home) else {
        return Ok(
            json!({"ok": true, "running": false, "message": "browser daemon is not running"}),
        );
    };
    let _ = daemon_http_client()?
        .post(format!("http://{}/api/shutdown", meta.bind))
        .timeout(Duration::from_secs(2))
        .send()
        .await;
    if pid_is_alive(meta.pid) {
        kill_pid(meta.pid);
    }
    clear_daemon_meta(home);
    Ok(json!({"ok": true, "running": false, "stopped_pid": meta.pid}))
}

pub async fn daemon_status(home: &Path) -> Value {
    match load_daemon_meta(home) {
        Some(meta) => {
            let healthy = daemon_healthy(&meta).await;
            json!({
                "running": healthy,
                "pid": meta.pid,
                "bind": meta.bind,
                "idle_timeout_secs": meta.idle_timeout_secs,
                "started_at_ms": meta.started_at_ms,
                "auto_daemon": load_settings(home).auto_daemon,
            })
        }
        None => json!({
            "running": false,
            "auto_daemon": load_settings(home).auto_daemon,
        }),
    }
}

/// HTTP budget for a forwarded call: never shorter than the caller's
/// `timeout_ms` or `max_ms` (plus slack for launch and response), so the
/// daemon's own timeout or clean max_ms partial result always arrives first.
pub fn forward_request_timeout_ms(args: &Value) -> u64 {
    let field = |name: &str| args.get(name).and_then(|v| v.as_u64());
    let budget = match (field("timeout_ms"), field("max_ms")) {
        (None, None) => 120_000,
        (a, b) => a.unwrap_or(0).max(b.unwrap_or(0)),
    };
    budget.saturating_add(30_000).max(120_000)
}

pub async fn forward_adapter_run(
    meta: &DaemonMeta,
    session: &str,
    tool: &str,
    args: Value,
) -> Result<crate::adapters::AdapterRunResult> {
    let req_timeout_ms = forward_request_timeout_ms(&args);
    let client = daemon_http_client()?;
    let body = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {
            "name": tool,
            "arguments": merge_session(args, session),
        }
    });
    let response = client
        .post(format!("http://{}/rpc", meta.bind))
        .timeout(Duration::from_millis(req_timeout_ms))
        .json(&body)
        .send()
        .await
        .map_err(|e| OsMiniError::Other(format!("browser daemon request failed: {e}")))?;
    let value: Value = response
        .json()
        .await
        .map_err(|e| OsMiniError::Other(format!("browser daemon JSON failed: {e}")))?;
    if let Some(err) = value.get("error") {
        return Err(OsMiniError::Other(format!("browser daemon error: {err}")));
    }
    let result = value.get("result").cloned().unwrap_or(Value::Null);
    if result.get("isError").and_then(|v| v.as_bool()) == Some(true) {
        let text = result
            .get("content")
            .and_then(|v| v.as_array())
            .and_then(|arr| arr.first())
            .and_then(|item| item.get("text"))
            .and_then(|v| v.as_str())
            .unwrap_or("browser daemon tool failed");
        return Err(OsMiniError::Other(text.to_string()));
    }
    let text = result
        .get("content")
        .and_then(|v| v.as_array())
        .and_then(|arr| arr.first())
        .and_then(|item| item.get("text"))
        .and_then(|v| v.as_str())
        .ok_or_else(|| OsMiniError::Other("browser daemon returned no tool result".into()))?;
    serde_json::from_str(text).map_err(|e| {
        OsMiniError::Other(format!(
            "browser daemon result was not an adapter payload: {e}"
        ))
    })
}

fn merge_session(mut args: Value, session: &str) -> Value {
    if let Some(obj) = args.as_object_mut() {
        obj.entry("session")
            .or_insert_with(|| Value::String(session.to_string()));
        obj.insert("daemon".into(), Value::Bool(false));
    }
    args
}

async fn pick_bind() -> Result<String> {
    if health_ok(DEFAULT_DAEMON_BIND).await {
        // Port is taken by something else that is not our daemon.
    }
    let listener = tokio::net::TcpListener::bind(DEFAULT_DAEMON_BIND).await;
    match listener {
        Ok(listener) => {
            let addr = listener.local_addr()?;
            drop(listener);
            Ok(addr.to_string())
        }
        Err(_) => {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
            let addr = listener.local_addr()?;
            drop(listener);
            Ok(addr.to_string())
        }
    }
}

async fn health_ok(bind: &str) -> bool {
    let Ok(client) = daemon_http_client() else {
        return false;
    };
    match client
        .get(format!("http://{bind}/health"))
        .timeout(Duration::from_millis(400))
        .send()
        .await
    {
        Ok(resp) => resp.status().is_success(),
        Err(_) => false,
    }
}

fn spawn_detached(exe: &Path, home: &Path, args: &[String]) -> Result<()> {
    #[cfg(windows)]
    {
        spawn_detached_windows(dunce::simplified(exe), dunce::simplified(home), args)
    }
    #[cfg(not(windows))]
    {
        let mut cmd = std::process::Command::new(exe);
        cmd.args(args)
            .current_dir(home)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }
        cmd.spawn()
            .map_err(|e| OsMiniError::Other(format!("failed to spawn browser daemon: {e}")))?;
        Ok(())
    }
}

/// Spawn the daemon on Windows with `bInheritHandles = FALSE` so the background
/// process NEVER inherits the parent CLI's stdout/stderr pipes (which would
/// otherwise keep piped callers blocked until the daemon's idle timeout expires).
#[cfg(windows)]
fn spawn_detached_windows(exe: &Path, home: &Path, args: &[String]) -> Result<()> {
    use std::ffi::{c_void, OsStr};
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::CloseHandle;

    #[repr(C)]
    struct StartupInfoW {
        cb: u32,
        lp_reserved: *mut u16,
        lp_desktop: *mut u16,
        lp_title: *mut u16,
        dw_x: u32,
        dw_y: u32,
        dw_x_size: u32,
        dw_y_size: u32,
        dw_x_count_chars: u32,
        dw_y_count_chars: u32,
        dw_fill_attribute: u32,
        dw_flags: u32,
        w_show_window: u16,
        cb_reserved2: u16,
        lp_reserved2: *mut u8,
        h_std_input: *mut c_void,
        h_std_output: *mut c_void,
        h_std_error: *mut c_void,
    }

    #[repr(C)]
    struct ProcessInformation {
        h_process: *mut c_void,
        h_thread: *mut c_void,
        dw_process_id: u32,
        dw_thread_id: u32,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateProcessW(
            lp_application_name: *const u16,
            lp_command_line: *mut u16,
            lp_process_attributes: *const c_void,
            lp_thread_attributes: *const c_void,
            b_inherit_handles: i32,
            dw_creation_flags: u32,
            lp_environment: *const c_void,
            lp_current_directory: *const u16,
            lp_startup_info: *const StartupInfoW,
            lp_process_information: *mut ProcessInformation,
        ) -> i32;
    }

    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    fn quote_arg(arg: &str) -> String {
        if !arg.is_empty() && !arg.chars().any(|c| c == ' ' || c == '\t' || c == '"') {
            return arg.to_string();
        }
        let mut out = String::from("\"");
        let mut backslashes = 0usize;
        for ch in arg.chars() {
            match ch {
                '\\' => backslashes += 1,
                '"' => {
                    for _ in 0..(backslashes * 2 + 1) {
                        out.push('\\');
                    }
                    out.push('"');
                    backslashes = 0;
                }
                _ => {
                    for _ in 0..backslashes {
                        out.push('\\');
                    }
                    backslashes = 0;
                    out.push(ch);
                }
            }
        }
        for _ in 0..(backslashes * 2) {
            out.push('\\');
        }
        out.push('"');
        out
    }

    let mut cmdline = quote_arg(&exe.display().to_string());
    for arg in args {
        cmdline.push(' ');
        cmdline.push_str(&quote_arg(arg));
    }
    let mut cmdline_w: Vec<u16> = OsStr::new(&cmdline).encode_wide().chain(Some(0)).collect();
    let app_w: Vec<u16> = exe.as_os_str().encode_wide().chain(Some(0)).collect();
    let cwd_w: Vec<u16> = home.as_os_str().encode_wide().chain(Some(0)).collect();

    let mut si: StartupInfoW = unsafe { std::mem::zeroed() };
    si.cb = std::mem::size_of::<StartupInfoW>() as u32;
    let mut pi: ProcessInformation = unsafe { std::mem::zeroed() };
    let flags = CREATE_NO_WINDOW | DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP;
    let ok = unsafe {
        CreateProcessW(
            app_w.as_ptr(),
            cmdline_w.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            0, // bInheritHandles = FALSE: do not inherit parent stdout/stderr pipes
            flags,
            std::ptr::null(),
            cwd_w.as_ptr(),
            &si,
            &mut pi,
        )
    };
    if ok == 0 {
        let err = std::io::Error::last_os_error();
        return Err(OsMiniError::Other(format!(
            "failed to spawn browser daemon: {err}"
        )));
    }
    unsafe {
        if !pi.h_thread.is_null() {
            CloseHandle(pi.h_thread);
        }
        if !pi.h_process.is_null() {
            CloseHandle(pi.h_process);
        }
    }
    Ok(())
}

fn kill_pid(pid: u32) {
    #[cfg(unix)]
    {
        let _ = std::process::Command::new("kill")
            .args(["-TERM", &pid.to_string()])
            .status();
    }
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .status();
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn daemon_metadata_parses_and_rejects_empty() {
        let meta = parse_daemon_meta(
            r#"{"pid": 4242, "bind": "127.0.0.1:7421", "idle_timeout_secs": 300}"#,
        )
        .unwrap();
        assert_eq!(meta.pid, 4242);
        assert_eq!(meta.bind, "127.0.0.1:7421");
        assert_eq!(meta.idle_timeout_secs, 300);
        assert!(parse_daemon_meta(r#"{"pid": 0, "bind": "127.0.0.1:7421"}"#).is_none());
        assert!(parse_daemon_meta("not-json").is_none());
        assert_eq!(idle_timeout_secs(None), 300);
        assert_eq!(idle_timeout_secs(Some(0)), 1);
        assert_eq!(idle_timeout_secs(Some(12)), 12);
    }

    #[test]
    fn forward_timeout_covers_caller_timeout_and_max_ms() {
        use serde_json::json;
        assert_eq!(forward_request_timeout_ms(&json!({})), 150_000);
        assert_eq!(forward_request_timeout_ms(&json!({"timeout_ms": 1_000})), 120_000);
        assert_eq!(forward_request_timeout_ms(&json!({"timeout_ms": 300_000})), 330_000);
        assert_eq!(forward_request_timeout_ms(&json!({"max_ms": 200_000})), 230_000);
        assert_eq!(
            forward_request_timeout_ms(&json!({"timeout_ms": 90_000, "max_ms": 200_000})),
            230_000
        );
    }

    #[test]
    fn live_daemon_pid_without_procfs() {
        assert!(pid_is_alive(std::process::id()));
        assert!(!pid_is_alive(0));
    }

    #[test]
    fn daemon_lock_file_round_trip_and_auto_setting() {
        let dir = tempdir().unwrap();
        let meta = DaemonMeta {
            pid: 99,
            bind: "127.0.0.1:7421".into(),
            started_at_ms: 1,
            idle_timeout_secs: 300,
        };
        save_daemon_meta(dir.path(), &meta).unwrap();
        assert_eq!(load_daemon_meta(dir.path()).unwrap(), meta);
        assert!(daemon_path(dir.path()).ends_with("browser-daemon.json"));
        clear_daemon_meta(dir.path());
        assert!(load_daemon_meta(dir.path()).is_none());

        assert!(!load_settings(dir.path()).auto_daemon);
        save_settings(dir.path(), &BrowserSettings { auto_daemon: true }).unwrap();
        assert!(load_settings(dir.path()).auto_daemon);
        assert!(daemon_requested(&json!({}), dir.path()));
        assert!(daemon_requested(&json!({"daemon": true}), dir.path()));
        save_settings(dir.path(), &BrowserSettings { auto_daemon: false }).unwrap();
        assert!(!daemon_requested(&json!({}), dir.path()));
        assert!(daemon_requested(&json!({"auto_daemon": true}), dir.path()));
    }
}
