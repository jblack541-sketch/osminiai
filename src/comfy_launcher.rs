//! Safe, single-flight, managed ComfyUI discovery and auto-start.
//!
//! Security invariants:
//! - Never executes arbitrary commands or lets an agent/model pick the binary.
//! - Strictly validates known ComfyUI directory layouts (Windows portable and Git+venv on
//!   Windows/Linux/macOS; ComfyUI Desktop is intentionally unsupported until its
//!   `config.json`/`--base-directory` layout is verified).
//! - Canonicalizes `root`, `main_py`, and `python_exe.parent()` (without resolving `python_exe`
//!   itself so Unix venv symlinks like `venv/bin/python` -> `/usr/bin/python3.12` remain intact
//!   and activate the venv properly), enforces that both `main_py` and `python_exe.parent()` stay
//!   inside canonical `root`, `main_py` filename is `main.py`, and `python_exe` filename is
//!   `python`, `python3`, or `python.exe`.
//! - Refuses any non-loopback or non-`http://` ComfyUI URL before launching anything.
//! - Always passes `--disable-auto-launch` so ComfyUI never pops open a browser window.
//! - Single-flight launch lock ensures concurrent media requests launch ComfyUI at most once.
//! - Never tracks, interrupts, or stops a ComfyUI instance that was already running (user-started).

use serde::{Deserialize, Serialize};
use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ComfyLayout {
    WindowsPortable,
    GitVenv,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedComfyInstall {
    pub root: PathBuf,
    pub python_exe: PathBuf,
    pub main_py: PathBuf,
    pub layout: ComfyLayout,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnsureComfyOutcome {
    AlreadyRunning,
    AlreadyRunningAt(String),
    StartedByUs { layout: ComfyLayout },
}

impl EnsureComfyOutcome {
    pub fn effective_url<'a>(&'a self, requested_base: &'a str) -> &'a str {
        match self {
            EnsureComfyOutcome::AlreadyRunningAt(url) => url.as_str(),
            EnsureComfyOutcome::AlreadyRunning | EnsureComfyOutcome::StartedByUs { .. } => {
                requested_base
            }
        }
    }
}

pub const COMFYUI_DEFAULT_URL: &str = "http://127.0.0.1:8188";
pub const COMFYUI_DESKTOP_URL: &str = "http://127.0.0.1:8000";

struct ManagedComfy {
    child: Child,
    last_used: Instant,
    #[allow(dead_code)]
    layout: ComfyLayout,
    #[allow(dead_code)]
    base_url: String,
}

const DEFAULT_IDLE_TIMEOUT: Duration = Duration::from_secs(10 * 60);
const REAPER_TICK: Duration = Duration::from_secs(30);
const PROBE_TIMEOUT: Duration = Duration::from_secs(2);
const POLL_INTERVAL: Duration = Duration::from_millis(400);

static LAUNCH_LOCK: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
static MANAGED_COMFY: OnceLock<Mutex<Option<ManagedComfy>>> = OnceLock::new();
static REAPER_STARTED: AtomicBool = AtomicBool::new(false);

fn launch_lock() -> &'static tokio::sync::Mutex<()> {
    LAUNCH_LOCK.get_or_init(|| tokio::sync::Mutex::new(()))
}

fn managed_slot() -> &'static Mutex<Option<ManagedComfy>> {
    MANAGED_COMFY.get_or_init(|| Mutex::new(None))
}

/// Validate that a candidate `(root, python_exe, main_py)` tuple satisfies all
/// safety invariants:
/// - `root`, `main_py`, and `python_exe.parent()` canonicalize cleanly.
/// - `python_exe` itself is NOT canonicalized so Unix venv symlinks (e.g. `venv/bin/python` ->
///   `/usr/bin/python3.12`) remain valid and preserve venv activation when launched.
/// - `python_exe` contains no `..` components, exists (`symlink_metadata`), resolves to a regular
///   file (`metadata().is_file()`), and has filename `python`, `python3`, or `python.exe`.
/// - `canonical(python_exe.parent())` and `canonical(main_py)` stay inside `canonical(root)`.
/// - `main_py` is a regular file named `main.py`.
pub fn validate_comfyui_paths(
    root: &Path,
    python_exe: &Path,
    main_py: &Path,
    layout: ComfyLayout,
) -> Result<ValidatedComfyInstall, String> {
    if !root.is_dir() {
        return Err("ComfyUI root folder does not exist.".to_string());
    }
    if python_exe
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err("ComfyUI Python executable path cannot contain '..'.".to_string());
    }
    let canon_root = dunce::canonicalize(root)
        .map_err(|e| format!("Could not resolve ComfyUI root folder: {e}"))?;
    let canon_main = dunce::canonicalize(main_py)
        .map_err(|e| format!("Could not resolve ComfyUI main.py: {e}"))?;

    let py_parent = python_exe
        .parent()
        .ok_or_else(|| "ComfyUI Python executable must have a parent folder.".to_string())?;
    let canon_py_parent = dunce::canonicalize(py_parent)
        .map_err(|e| format!("Could not resolve ComfyUI Python folder: {e}"))?;

    if !canon_py_parent.starts_with(&canon_root) {
        return Err("ComfyUI Python executable escapes the ComfyUI root folder.".to_string());
    }
    if !canon_main.is_file() {
        return Err("ComfyUI main.py path is not a regular file.".to_string());
    }
    if !canon_main.starts_with(&canon_root) {
        return Err("ComfyUI main.py escapes the ComfyUI root folder.".to_string());
    }

    let raw_py_os_name = python_exe
        .file_name()
        .ok_or_else(|| "ComfyUI Python executable must have a filename.".to_string())?;
    let raw_py_name = raw_py_os_name
        .to_str()
        .map(|s| s.to_ascii_lowercase());
    let is_allowed_py = |name: Option<&str>| matches!(name, Some("python" | "python3" | "python.exe"));
    if !is_allowed_py(raw_py_name.as_deref()) {
        return Err(
            "ComfyUI Python executable must be named python, python3, or python.exe.".to_string(),
        );
    }

    // Preserve the unresolved filename inside the canonical parent directory so Unix venv
    // symlinks (venv/bin/python -> /usr/bin/python3.12) stay inside the venv when spawned.
    let preserved_py = canon_py_parent.join(raw_py_os_name);
    fs::symlink_metadata(&preserved_py)
        .map_err(|e| format!("ComfyUI Python executable does not exist: {e}"))?;
    let py_meta = fs::metadata(&preserved_py)
        .map_err(|e| format!("ComfyUI Python executable target could not be read: {e}"))?;
    if !py_meta.is_file() {
        return Err("ComfyUI Python path is not a regular file.".to_string());
    }

    let raw_main_name = main_py.file_name().and_then(|n| n.to_str());
    let canon_main_name = canon_main.file_name().and_then(|n| n.to_str());
    if raw_main_name != Some("main.py") || canon_main_name != Some("main.py") {
        return Err("ComfyUI entry script must be named main.py.".to_string());
    }

    Ok(ValidatedComfyInstall {
        root: canon_root,
        python_exe: preserved_py,
        main_py: canon_main,
        layout,
    })
}

/// Inspect a candidate directory against the two verified ComfyUI layouts:
/// 1. `WindowsPortable`: `<root>/python_embeded/python.exe` + `<root>/ComfyUI/main.py`
///    (also accepts `<root>/ComfyUI` when its parent has `python_embeded/python.exe`).
/// 2. `GitVenv` (Windows/Linux/macOS): `<root>/main.py` (or `<root>/ComfyUI/main.py`) +
///    `<root>/(venv|.venv)/(Scripts/python.exe | bin/python3 | bin/python)`.
///
/// Note: ComfyUI Desktop is intentionally unsupported until its `config.json` /
/// `--base-directory` layout is verified.
pub fn validate_comfyui_install(candidate: &Path) -> Option<ValidatedComfyInstall> {
    if !candidate.is_dir() {
        return None;
    }

    // Reject candidates that contain explicit parent-directory traversal components.
    if candidate
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return None;
    }

    // 1. Windows portable: <root>/python_embeded/python.exe + <root>/ComfyUI/main.py
    let portable_py = candidate.join("python_embeded").join("python.exe");
    let portable_main = candidate.join("ComfyUI").join("main.py");
    if let Ok(valid) = validate_comfyui_paths(
        candidate,
        &portable_py,
        &portable_main,
        ComfyLayout::WindowsPortable,
    ) {
        return Some(valid);
    }

    // Also support Windows portable when the user saved `<portable>/ComfyUI`.
    let direct_main = candidate.join("main.py");
    if direct_main.is_file() {
        if let Some(parent) = candidate.parent() {
            let sibling_portable_py = parent.join("python_embeded").join("python.exe");
            if let Ok(valid) = validate_comfyui_paths(
                parent,
                &sibling_portable_py,
                &direct_main,
                ComfyLayout::WindowsPortable,
            ) {
                return Some(valid);
            }
        }
    }

    // 2. Git + venv (Windows/Linux/macOS):
    //    main.py at <root>/main.py or <root>/ComfyUI/main.py
    //    python at <root>/(venv|.venv)/Scripts/python.exe (Win) or
    //              <root>/(venv|.venv)/bin/python3 or python (Unix)
    let main_candidates = [candidate.join("main.py"), candidate.join("ComfyUI").join("main.py")];
    let venv_py_candidates = [
        candidate.join("venv").join("Scripts").join("python.exe"),
        candidate.join(".venv").join("Scripts").join("python.exe"),
        candidate.join("venv").join("bin").join("python3"),
        candidate.join("venv").join("bin").join("python"),
        candidate.join(".venv").join("bin").join("python3"),
        candidate.join(".venv").join("bin").join("python"),
    ];
    for main_py in &main_candidates {
        if !main_py.is_file() {
            continue;
        }
        for py in &venv_py_candidates {
            if let Ok(valid) = validate_comfyui_paths(candidate, py, main_py, ComfyLayout::GitVenv) {
                return Some(valid);
            }
        }
    }

    None
}

fn candidate_comfyui_dirs(
    home: &Path,
    saved_dir: Option<&str>,
    include_host_defaults: bool,
) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(saved) = saved_dir.map(str::trim).filter(|s| !s.is_empty()) {
        dirs.push(PathBuf::from(saved));
    }

    if include_host_defaults {
        if let Some(env_dir) = std::env::var_os("OSMINIAI_COMFYUI_DIR").filter(|v| !v.is_empty()) {
            dirs.push(PathBuf::from(env_dir));
        }
        if let Some(env_dir) = std::env::var_os("COMFYUI_DIR").filter(|v| !v.is_empty()) {
            dirs.push(PathBuf::from(env_dir));
        }

        #[cfg(windows)]
        {
            dirs.push(PathBuf::from(r"C:\AI\ComfyUI"));
            if let Some(user_profile) = std::env::var_os("USERPROFILE").filter(|v| !v.is_empty()) {
                let up = PathBuf::from(user_profile);
                dirs.push(up.join("ComfyUI"));
                dirs.push(up.join("ComfyUI_windows_portable"));
                dirs.push(up.join("Desktop").join("ComfyUI_windows_portable"));
            }
            dirs.push(PathBuf::from(r"C:\ComfyUI_windows_portable"));
            dirs.push(PathBuf::from(r"C:\ComfyUI"));
        }

        #[cfg(not(windows))]
        {
            if let Some(user_home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
                let uh = PathBuf::from(user_home);
                dirs.push(uh.join("ComfyUI"));
                dirs.push(uh.join("AI").join("ComfyUI"));
            }
            dirs.push(PathBuf::from("/opt/ComfyUI"));
        }
    }

    dirs.push(home.join("tools").join("comfyui"));
    dirs.push(home.join("comfyui"));
    dirs
}

/// Discover and strictly validate a local ComfyUI installation.
/// When `include_host_defaults` is `false`, only `saved_dir` and OSminiAI's `home`
/// subdirectories are scanned (never ambient `COMFYUI_DIR` or host paths like
/// `C:\AI\ComfyUI`, `~/ComfyUI`, or `/opt/ComfyUI`).
pub fn discover_validated_comfyui_in(
    home: &Path,
    saved_dir: Option<&str>,
    include_host_defaults: bool,
) -> Option<ValidatedComfyInstall> {
    for candidate in candidate_comfyui_dirs(home, saved_dir, include_host_defaults) {
        if let Some(valid) = validate_comfyui_install(&candidate) {
            return Some(valid);
        }
    }
    None
}

/// Discover and strictly validate a local ComfyUI installation.
/// Automatically disables host-default scanning during tests for CI isolation.
pub fn discover_validated_comfyui(
    home: &Path,
    saved_dir: Option<&str>,
) -> Option<ValidatedComfyInstall> {
    discover_validated_comfyui_in(home, saved_dir, !cfg!(test))
}

/// Validate that a ComfyUI base URL uses `http://` and a loopback host
/// (`127.0.0.1`, `localhost`, or `::1`). Returns `(normalized_base_url, port)`.
pub fn validate_loopback_comfyui_url(raw: &str) -> Result<(String, u16), String> {
    let trimmed = raw.trim().trim_end_matches('/');
    let url = reqwest::Url::parse(trimmed)
        .map_err(|_| "ComfyUI URL must be a valid http:// loopback address.".to_string())?;

    if url.scheme() != "http" {
        return Err("ComfyUI auto-start only allows http:// loopback URLs.".to_string());
    }
    if !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || (!url.path().is_empty() && url.path() != "/")
    {
        return Err("ComfyUI URL must be a plain loopback origin without credentials, path, or query.".to_string());
    }

    let is_loopback = matches!(
        url.host_str(),
        Some("127.0.0.1" | "localhost" | "[::1]" | "::1")
    );
    if !is_loopback {
        return Err(
            "ComfyUI URL must point to this PC (127.0.0.1, localhost, or [::1]).".to_string(),
        );
    }

    let port = url.port_or_known_default().unwrap_or(8188);
    Ok((trimmed.to_string(), port))
}

async fn probe_comfyui_ready(base_url: &str) -> bool {
    let Ok(client) = reqwest::Client::builder()
        .no_proxy()
        .connect_timeout(PROBE_TIMEOUT)
        .timeout(PROBE_TIMEOUT)
        .build()
    else {
        return false;
    };
    client
        .get(format!("{base_url}/system_stats"))
        .send()
        .await
        .is_ok_and(|r| r.status().is_success())
}

/// Probe a candidate ComfyUI Desktop URL (`http://127.0.0.1:8000` by default) and require
/// valid ComfyUI `/system_stats` JSON containing both `"system"` and `"devices"` keys so
/// unrelated HTTP servers on port 8000 are never mistaken for ComfyUI Desktop.
pub async fn probe_comfyui_desktop_ready(base_url: &str) -> bool {
    let Ok(client) = reqwest::Client::builder()
        .no_proxy()
        .connect_timeout(PROBE_TIMEOUT)
        .timeout(PROBE_TIMEOUT)
        .build()
    else {
        return false;
    };
    let Ok(resp) = client
        .get(format!("{base_url}/system_stats"))
        .send()
        .await
    else {
        return false;
    };
    if !resp.status().is_success() {
        return false;
    }
    let Ok(val) = resp.json::<serde_json::Value>().await else {
        return false;
    };
    val.get("system").is_some() && val.get("devices").is_some()
}

/// Probe for an already-running ComfyUI instance at `default_base`, and if `default_base` is
/// the standard `http://127.0.0.1:8188`, also probe ComfyUI Desktop's official port `8000`.
pub async fn probe_running_comfyui_url(default_base: &str) -> Option<String> {
    let (normalized, _) = validate_loopback_comfyui_url(default_base).ok()?;
    if probe_comfyui_ready(&normalized).await {
        return Some(normalized);
    }
    if normalized == COMFYUI_DEFAULT_URL && probe_comfyui_desktop_ready(COMFYUI_DESKTOP_URL).await {
        return Some(COMFYUI_DESKTOP_URL.to_string());
    }
    None
}

/// Build the launch command for a validated ComfyUI installation without opening a browser.
pub(crate) fn build_comfyui_command(
    install: &ValidatedComfyInstall,
    port: u16,
    vram_mb: u64,
    home: &Path,
) -> Command {
    let mut cmd = Command::new(&install.python_exe);
    let low_vram = vram_mb > 0 && vram_mb <= 8192;
    let port_str = port.to_string();

    match install.layout {
        ComfyLayout::WindowsPortable => {
            cmd.arg("-s")
                .arg(r"ComfyUI\main.py")
                .arg("--windows-standalone-build")
                .arg("--disable-auto-launch");
            if low_vram {
                cmd.arg("--lowvram").arg("--disable-smart-memory");
            }
            cmd.arg("--listen")
                .arg("127.0.0.1")
                .arg("--port")
                .arg(&port_str);
            cmd.current_dir(&install.root);
        }
        ComfyLayout::GitVenv => {
            cmd.arg(&install.main_py).arg("--disable-auto-launch");
            if low_vram {
                cmd.arg("--lowvram").arg("--disable-smart-memory");
            }
            cmd.arg("--listen")
                .arg("127.0.0.1")
                .arg("--port")
                .arg(&port_str);
            cmd.current_dir(install.main_py.parent().unwrap_or(&install.root));
        }
    }

    cmd.stdin(Stdio::null());
    let logs_dir = home.join("logs");
    let log_file = fs::create_dir_all(&logs_dir)
        .ok()
        .and_then(|_| {
            OpenOptions::new()
                .create(true)
                .append(true)
                .open(logs_dir.join("comfyui-managed.log"))
                .ok()
        });
    if let Some(stdout_file) = log_file {
        if let Ok(stderr_file) = stdout_file.try_clone() {
            cmd.stdout(Stdio::from(stdout_file));
            cmd.stderr(Stdio::from(stderr_file));
        } else {
            cmd.stdout(Stdio::from(stdout_file));
            cmd.stderr(Stdio::null());
        }
    } else {
        cmd.stdout(Stdio::null());
        cmd.stderr(Stdio::null());
    }

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }

    cmd
}

fn ensure_idle_reaper_started() {
    if REAPER_STARTED
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_ok()
    {
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                loop {
                    tokio::time::sleep(REAPER_TICK).await;
                    reap_if_idle(DEFAULT_IDLE_TIMEOUT);
                }
            });
        } else {
            REAPER_STARTED.store(false, Ordering::SeqCst);
        }
    }
}

fn reap_if_idle(idle_timeout: Duration) {
    if crate::local_models::is_media_job_busy() {
        return;
    }
    let to_stop = {
        let Ok(mut guard) = managed_slot().lock() else {
            return;
        };
        let should_stop = guard
            .as_ref()
            .is_some_and(|m| m.last_used.elapsed() >= idle_timeout);
        if should_stop {
            guard.take()
        } else {
            None
        }
    };
    if let Some(mut managed) = to_stop {
        let _ = managed.child.kill();
        let _ = managed.child.wait();
    }
}

/// Update `last_used` timestamp for our managed ComfyUI process (if we started it).
pub fn touch_managed_comfyui() {
    if let Ok(mut guard) = managed_slot().lock() {
        if let Some(ref mut managed) = *guard {
            managed.last_used = Instant::now();
        }
    }
}

/// Returns `true` if OSminiAI started a managed ComfyUI process and it has already exited
/// (e.g., crashed mid-job with an access violation or OOM kill).
/// Returns `false` if ComfyUI is still running or was not started by OSminiAI.
pub fn managed_comfyui_exited() -> bool {
    let Ok(mut guard) = managed_slot().lock() else {
        return false;
    };
    if let Some(ref mut managed) = *guard {
        return matches!(managed.child.try_wait(), Ok(Some(_)));
    }
    false
}

/// Returns `true` if OSminiAI currently owns a live managed ComfyUI child process.
pub fn is_managed_comfyui_running() -> bool {
    let Ok(mut guard) = managed_slot().lock() else {
        return false;
    };
    if let Some(ref mut managed) = *guard {
        return matches!(managed.child.try_wait(), Ok(None));
    }
    false
}

#[cfg(test)]
#[allow(dead_code)]
pub(crate) fn set_managed_child_for_test(child: Child, base_url: String) {
    if let Ok(mut guard) = managed_slot().lock() {
        if let Some(mut old) = guard.replace(ManagedComfy {
            child,
            last_used: Instant::now(),
            layout: ComfyLayout::GitVenv,
            base_url,
        }) {
            let _ = old.child.kill();
            let _ = old.child.wait();
        }
    }
}

/// Kill and wait ONLY on the ComfyUI process that OSminiAI itself started.
/// Complete no-op if ComfyUI was started by the user or is not managed by us.
pub fn stop_managed_comfyui() {
    let to_stop = {
        let Ok(mut guard) = managed_slot().lock() else {
            return;
        };
        guard.take()
    };
    if let Some(mut managed) = to_stop {
        let _ = managed.child.kill();
        let _ = managed.child.wait();
    }
}

/// Ensure ComfyUI is reachable at `comfyui_base`.
/// If already running, returns `EnsureComfyOutcome::AlreadyRunning` without tracking it.
/// Otherwise performs a single-flight validated launch, calls `on_starting()`, polls
/// `/system_stats` until ready or early exit/timeout, and tracks the managed child for
/// idle reaping and graceful server shutdown.
pub async fn ensure_comfyui_running<F>(
    comfyui_base: &str,
    home: &Path,
    saved_dir: Option<&str>,
    vram_mb: u64,
    startup_timeout: Duration,
    on_starting: F,
) -> Result<EnsureComfyOutcome, String>
where
    F: FnOnce(),
{
    let home_owned = home.to_path_buf();
    let saved_owned = saved_dir.map(ToString::to_string);
    let secondary_desktop = if comfyui_base.trim().trim_end_matches('/') == COMFYUI_DEFAULT_URL {
        Some(COMFYUI_DESKTOP_URL)
    } else {
        None
    };
    ensure_comfyui_running_with_secondary(
        comfyui_base,
        secondary_desktop,
        startup_timeout,
        on_starting,
        move || discover_validated_comfyui(&home_owned, saved_owned.as_deref()),
        move |install, port| {
            let mut cmd = build_comfyui_command(install, port, vram_mb, home);
            cmd.spawn()
                .map_err(|e| format!("Failed to start ComfyUI process: {e}"))
        },
        POLL_INTERVAL,
    )
    .await
}

#[allow(dead_code)]
async fn ensure_comfyui_running_with<F, D, S>(
    comfyui_base: &str,
    startup_timeout: Duration,
    on_starting: F,
    discover_fn: D,
    spawn_fn: S,
    poll_interval: Duration,
) -> Result<EnsureComfyOutcome, String>
where
    F: FnOnce(),
    D: FnOnce() -> Option<ValidatedComfyInstall>,
    S: FnOnce(&ValidatedComfyInstall, u16) -> Result<Child, String>,
{
    ensure_comfyui_running_with_secondary(
        comfyui_base,
        None,
        startup_timeout,
        on_starting,
        discover_fn,
        spawn_fn,
        poll_interval,
    )
    .await
}

async fn ensure_comfyui_running_with_secondary<F, D, S>(
    comfyui_base: &str,
    secondary_desktop_base: Option<&str>,
    startup_timeout: Duration,
    on_starting: F,
    discover_fn: D,
    spawn_fn: S,
    poll_interval: Duration,
) -> Result<EnsureComfyOutcome, String>
where
    F: FnOnce(),
    D: FnOnce() -> Option<ValidatedComfyInstall>,
    S: FnOnce(&ValidatedComfyInstall, u16) -> Result<Child, String>,
{
    let (normalized_base, port) = validate_loopback_comfyui_url(comfyui_base)?;
    let normalized_secondary = match secondary_desktop_base {
        Some(sec) => Some(validate_loopback_comfyui_url(sec)?.0),
        None => None,
    };

    if probe_comfyui_ready(&normalized_base).await {
        return Ok(EnsureComfyOutcome::AlreadyRunning);
    }
    if let Some(ref sec) = normalized_secondary {
        if probe_comfyui_desktop_ready(sec).await {
            return Ok(EnsureComfyOutcome::AlreadyRunningAt(sec.clone()));
        }
    }

    let _guard = launch_lock().lock().await;

    // Re-probe after acquiring the single-flight lock so concurrent requests don't double-launch.
    if probe_comfyui_ready(&normalized_base).await {
        return Ok(EnsureComfyOutcome::AlreadyRunning);
    }
    if let Some(ref sec) = normalized_secondary {
        if probe_comfyui_desktop_ready(sec).await {
            return Ok(EnsureComfyOutcome::AlreadyRunningAt(sec.clone()));
        }
    }

    // Clean up any stale exited managed child before spawning a new one.
    if let Ok(mut slot) = managed_slot().lock() {
        if let Some(ref mut existing) = *slot {
            if existing.child.try_wait().ok().flatten().is_some() {
                *slot = None;
            }
        }
    }

    let install = discover_fn().ok_or_else(|| {
        "ComfyUI is not installed on this PC or its folder could not be validated. Install ComfyUI and set its folder in Local Models settings (or set OSMINIAI_COMFYUI_DIR).".to_string()
    })?;

    on_starting();

    let mut child = spawn_fn(&install, port)?;
    let deadline = Instant::now() + startup_timeout;

    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let code_str = status
                    .code()
                    .map(|c| format!("exit code {c}"))
                    .unwrap_or_else(|| "terminated by signal".to_string());
                return Err(format!(
                    "ComfyUI exited early ({code_str}) before becoming ready. Check logs/comfyui-managed.log for details."
                ));
            }
            Ok(None) => {}
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("Could not monitor ComfyUI process: {e}"));
            }
        }

        if probe_comfyui_ready(&normalized_base).await {
            if let Ok(mut slot) = managed_slot().lock() {
                if let Some(mut old) = slot.replace(ManagedComfy {
                    child,
                    last_used: Instant::now(),
                    layout: install.layout,
                    base_url: normalized_base,
                }) {
                    let _ = old.child.kill();
                    let _ = old.child.wait();
                }
            }
            ensure_idle_reaper_started();
            return Ok(EnsureComfyOutcome::StartedByUs {
                layout: install.layout,
            });
        }

        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!(
                "ComfyUI did not become ready within {} seconds. Check logs/comfyui-managed.log for details.",
                startup_timeout.as_secs()
            ));
        }

        tokio::time::sleep(poll_interval).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{routing::get, Json, Router};
    use serde_json::json;
    use std::sync::atomic::AtomicUsize;
    use std::sync::Arc;
    use tokio::net::TcpListener;

    static LAUNCHER_TEST_MUTEX: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();

    fn launcher_test_lock() -> &'static tokio::sync::Mutex<()> {
        LAUNCHER_TEST_MUTEX.get_or_init(|| tokio::sync::Mutex::new(()))
    }

    #[test]
    fn discovery_validates_portable_and_git_venv_and_rejects_unsafe_paths() {
        // 1. Windows portable layout
        let portable_tmp = tempfile::tempdir().unwrap();
        let py_dir = portable_tmp.path().join("python_embeded");
        let comfy_dir = portable_tmp.path().join("ComfyUI");
        fs::create_dir_all(&py_dir).unwrap();
        fs::create_dir_all(&comfy_dir).unwrap();
        fs::write(py_dir.join("python.exe"), b"stub").unwrap();
        fs::write(comfy_dir.join("main.py"), b"# comfy").unwrap();

        let valid_portable = validate_comfyui_install(portable_tmp.path())
            .expect("Windows portable layout must validate");
        assert_eq!(valid_portable.layout, ComfyLayout::WindowsPortable);
        assert_eq!(
            valid_portable.python_exe.file_name().and_then(|s| s.to_str()),
            Some("python.exe")
        );
        assert_eq!(
            valid_portable.main_py.file_name().and_then(|s| s.to_str()),
            Some("main.py")
        );

        // Discovery prefers saved_dir
        let fake_home = tempfile::tempdir().unwrap();
        let discovered = discover_validated_comfyui(
            fake_home.path(),
            Some(portable_tmp.path().to_str().unwrap()),
        )
        .expect("discover_validated_comfyui should find saved_dir");
        assert_eq!(discovered.layout, ComfyLayout::WindowsPortable);

        // 2. Git + venv layout (Unix bin/python3 and Windows Scripts/python.exe)
        let git_unix = tempfile::tempdir().unwrap();
        fs::create_dir_all(git_unix.path().join(".venv").join("bin")).unwrap();
        fs::write(git_unix.path().join(".venv").join("bin").join("python3"), b"stub").unwrap();
        fs::write(git_unix.path().join("main.py"), b"# comfy").unwrap();
        let valid_git = validate_comfyui_install(git_unix.path())
            .expect("Git + .venv layout must validate");
        assert_eq!(valid_git.layout, ComfyLayout::GitVenv);

        let git_win = tempfile::tempdir().unwrap();
        fs::create_dir_all(git_win.path().join("venv").join("Scripts")).unwrap();
        fs::write(git_win.path().join("venv").join("Scripts").join("python.exe"), b"stub").unwrap();
        fs::write(git_win.path().join("main.py"), b"# comfy").unwrap();
        let valid_git_win = validate_comfyui_install(git_win.path())
            .expect("Git + venv Scripts/python.exe layout must validate");
        assert_eq!(valid_git_win.layout, ComfyLayout::GitVenv);

        // 3. Reject non-main.py
        let bad_main = git_unix.path().join("evil.py");
        fs::write(&bad_main, b"print('hi')").unwrap();
        assert!(validate_comfyui_paths(
            git_unix.path(),
            &git_unix.path().join(".venv/bin/python3"),
            &bad_main,
            ComfyLayout::GitVenv
        )
        .is_err());

        // 4. Reject arbitrary executable name
        let bad_exe = git_unix.path().join(".venv/bin/bash");
        fs::write(&bad_exe, b"stub").unwrap();
        assert!(validate_comfyui_paths(
            git_unix.path(),
            &bad_exe,
            &git_unix.path().join("main.py"),
            ComfyLayout::GitVenv
        )
        .is_err());

        // 5. Reject path traversal escaping root
        let outside = tempfile::tempdir().unwrap();
        let outside_main = outside.path().join("main.py");
        fs::write(&outside_main, b"# outside").unwrap();
        assert!(validate_comfyui_paths(
            git_unix.path(),
            &git_unix.path().join(".venv/bin/python3"),
            &outside_main,
            ComfyLayout::GitVenv
        )
        .is_err());

        // Candidate containing `..` is rejected by validate_comfyui_install
        let traversal_candidate = git_unix.path().join("sub").join("..");
        assert!(validate_comfyui_install(&traversal_candidate).is_none());

        // 6. Reject symlink escaping root (Unix)
        #[cfg(unix)]
        {
            let sym_root = tempfile::tempdir().unwrap();
            fs::create_dir_all(sym_root.path().join(".venv/bin")).unwrap();
            std::os::unix::fs::symlink(
                &outside_main,
                sym_root.path().join("main.py"),
            )
            .unwrap();
            fs::write(sym_root.path().join(".venv/bin/python3"), b"stub").unwrap();
            assert!(
                validate_comfyui_install(sym_root.path()).is_none(),
                "symlink escaping root must be rejected"
            );

            // Also reject symlinked venv/bin directory escaping root.
            let outside_bin = tempfile::tempdir().unwrap();
            fs::write(outside_bin.path().join("python3"), b"stub").unwrap();
            let bad_bin_root = tempfile::tempdir().unwrap();
            fs::create_dir_all(bad_bin_root.path().join(".venv")).unwrap();
            std::os::unix::fs::symlink(
                outside_bin.path(),
                bad_bin_root.path().join(".venv/bin"),
            )
            .unwrap();
            fs::write(bad_bin_root.path().join("main.py"), b"# comfy").unwrap();
            assert!(
                validate_comfyui_install(bad_bin_root.path()).is_none(),
                "symlinked venv/bin escaping root must be rejected"
            );
        }

        // 7. Reject unverified ComfyUI Desktop bundled layout
        let desktop_tmp = tempfile::tempdir().unwrap();
        fs::create_dir_all(desktop_tmp.path().join("resources/python/bin")).unwrap();
        fs::write(desktop_tmp.path().join("resources/python/bin/python3"), b"stub").unwrap();
        fs::write(desktop_tmp.path().join("main.py"), b"# comfy").unwrap();
        assert!(
            validate_comfyui_install(desktop_tmp.path()).is_none(),
            "unverified Desktop layout must not be accepted"
        );

        // 8. Test isolation: include_host_defaults=false never returns host paths
        let empty_home = tempfile::tempdir().unwrap();
        let candidates = candidate_comfyui_dirs(empty_home.path(), None, false);
        assert_eq!(
            candidates,
            vec![
                empty_home.path().join("tools").join("comfyui"),
                empty_home.path().join("comfyui"),
            ]
        );
        assert!(discover_validated_comfyui_in(empty_home.path(), None, false).is_none());
    }

    #[test]
    fn build_comfyui_command_disables_auto_launch_for_all_layouts() {
        let tmp = tempfile::tempdir().unwrap();
        for (layout, py, main) in [
            (
                ComfyLayout::WindowsPortable,
                tmp.path().join("python_embeded").join("python.exe"),
                tmp.path().join("ComfyUI").join("main.py"),
            ),
            (
                ComfyLayout::GitVenv,
                tmp.path().join("venv").join("bin").join("python3"),
                tmp.path().join("main.py"),
            ),
        ] {
            let install = ValidatedComfyInstall {
                root: tmp.path().to_path_buf(),
                python_exe: py,
                main_py: main,
                layout,
            };
            let cmd = build_comfyui_command(&install, 8188, 8192, tmp.path());
            let args: Vec<String> = cmd
                .get_args()
                .map(|a| a.to_string_lossy().into_owned())
                .collect();
            assert!(
                args.iter().any(|a| a == "--disable-auto-launch"),
                "layout {layout:?} must pass --disable-auto-launch, got {args:?}"
            );
            if layout == ComfyLayout::WindowsPortable {
                assert!(args.iter().any(|a| a == "--windows-standalone-build"));
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn unix_real_symlinked_venv_is_accepted_and_preserves_venv_python_path() {
        let tmp = tempfile::tempdir().unwrap();
        let venv_dir = tmp.path().join("venv");
        let status = Command::new("python3")
            .args(["-m", "venv", venv_dir.to_str().unwrap()])
            .status()
            .expect("python3 must be available on Unix test host");
        assert!(
            status.success(),
            "python3 -m venv failed with status {status}"
        );
        fs::write(tmp.path().join("main.py"), b"# comfy").unwrap();

        let fake_home = tempfile::tempdir().unwrap();
        let discovered = discover_validated_comfyui(
            fake_home.path(),
            Some(tmp.path().to_str().unwrap()),
        )
        .expect("discover_validated_comfyui must accept real Unix symlinked venv");

        assert_eq!(discovered.layout, ComfyLayout::GitVenv);
        let canon_root = dunce::canonicalize(tmp.path()).unwrap();
        assert_eq!(discovered.root, canon_root);
        assert!(
            discovered.python_exe.starts_with(canon_root.join("venv").join("bin")),
            "python_exe must preserve unresolved venv/bin path, got {}",
            discovered.python_exe.display()
        );
        let fname = discovered
            .python_exe
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap();
        assert!(matches!(fname, "python" | "python3"));
        // Verify the entry is indeed a symlink on this Unix system or inside venv/bin
        assert!(fs::symlink_metadata(&discovered.python_exe).is_ok());
        assert!(fs::metadata(&discovered.python_exe).unwrap().is_file());
    }

    #[test]
    fn loopback_url_validation_accepts_loopback_http_and_rejects_remote_or_https() {
        assert_eq!(
            validate_loopback_comfyui_url("http://127.0.0.1:8188").unwrap(),
            ("http://127.0.0.1:8188".to_string(), 8188)
        );
        assert_eq!(
            validate_loopback_comfyui_url("http://localhost:8188/").unwrap(),
            ("http://localhost:8188".to_string(), 8188)
        );
        assert_eq!(
            validate_loopback_comfyui_url("http://[::1]:8188").unwrap(),
            ("http://[::1]:8188".to_string(), 8188)
        );

        assert!(validate_loopback_comfyui_url("https://127.0.0.1:8188").is_err());
        assert!(validate_loopback_comfyui_url("http://192.168.1.50:8188").is_err());
        assert!(validate_loopback_comfyui_url("http://169.254.169.254:8188").is_err());
        assert!(validate_loopback_comfyui_url("http://example.com:8188").is_err());
        assert!(validate_loopback_comfyui_url("http://user:pass@127.0.0.1:8188").is_err());
        assert!(validate_loopback_comfyui_url("file:///etc/passwd").is_err());
    }

    #[tokio::test]
    async fn already_running_comfyui_is_reused_and_never_stopped() {
        let _test_guard = launcher_test_lock().lock().await;
        stop_managed_comfyui();

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new().route("/system_stats", get(|| async { Json(json!({"system": {}})) }));
        let server_handle = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let base = format!("http://{addr}");
        let started_flag = Arc::new(AtomicBool::new(false));
        let started_flag_clone = Arc::clone(&started_flag);
        let spawn_count = Arc::new(AtomicUsize::new(0));
        let spawn_count_clone = Arc::clone(&spawn_count);

        let outcome = ensure_comfyui_running_with(
            &base,
            Duration::from_secs(5),
            move || {
                started_flag_clone.store(true, Ordering::SeqCst);
            },
            || None,
            move |_, _| {
                spawn_count_clone.fetch_add(1, Ordering::SeqCst);
                Err("should not spawn".to_string())
            },
            Duration::from_millis(20),
        )
        .await
        .unwrap();

        assert_eq!(outcome, EnsureComfyOutcome::AlreadyRunning);
        assert!(!started_flag.load(Ordering::SeqCst));
        assert_eq!(spawn_count.load(Ordering::SeqCst), 0);

        // Stopping managed ComfyUI must NOT affect a user-started instance.
        stop_managed_comfyui();
        assert!(probe_comfyui_ready(&base).await);
        server_handle.abort();
    }

    #[tokio::test]
    async fn single_flight_launch_spawns_only_once_and_stop_cleans_up_managed_child() {
        let _test_guard = launcher_test_lock().lock().await;
        stop_managed_comfyui();

        let ready = Arc::new(AtomicBool::new(false));
        let ready_route = Arc::clone(&ready);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new().route(
            "/system_stats",
            get(move || {
                let r = Arc::clone(&ready_route);
                async move {
                    if r.load(Ordering::SeqCst) {
                        (axum::http::StatusCode::OK, Json(json!({"system": {}})))
                    } else {
                        (
                            axum::http::StatusCode::SERVICE_UNAVAILABLE,
                            Json(json!({"starting": true})),
                        )
                    }
                }
            }),
        );
        let server_handle = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let base = format!("http://{addr}");
        let fake_install = ValidatedComfyInstall {
            root: PathBuf::from("/tmp"),
            python_exe: PathBuf::from("/tmp/python3"),
            main_py: PathBuf::from("/tmp/main.py"),
            layout: ComfyLayout::GitVenv,
        };
        let spawn_count = Arc::new(AtomicUsize::new(0));
        let on_starting_count = Arc::new(AtomicUsize::new(0));

        let mut tasks = Vec::new();
        for _ in 0..4 {
            let base_c = base.clone();
            let inst_c = fake_install.clone();
            let spawn_c = Arc::clone(&spawn_count);
            let start_c = Arc::clone(&on_starting_count);
            let ready_c = Arc::clone(&ready);
            tasks.push(tokio::spawn(async move {
                ensure_comfyui_running_with(
                    &base_c,
                    Duration::from_secs(5),
                    move || {
                        start_c.fetch_add(1, Ordering::SeqCst);
                    },
                    move || Some(inst_c),
                    move |_, _| {
                        spawn_c.fetch_add(1, Ordering::SeqCst);
                        // Spawn a harmless long-running sleeper process as our mock managed child.
                        let child = {
                            #[cfg(windows)]
                            {
                                Command::new("cmd")
                                    .args(["/C", "ping -n 60 127.0.0.1 >NUL"])
                                    .stdin(Stdio::null())
                                    .stdout(Stdio::null())
                                    .stderr(Stdio::null())
                                    .spawn()
                                    .map_err(|e| e.to_string())?
                            }
                            #[cfg(not(windows))]
                            {
                                Command::new("sleep")
                                    .arg("60")
                                    .stdin(Stdio::null())
                                    .stdout(Stdio::null())
                                    .stderr(Stdio::null())
                                    .spawn()
                                    .map_err(|e| e.to_string())?
                            }
                        };
                        // Mark mock server ready shortly after spawn so concurrent callers see it ready.
                        let ready_delayed = Arc::clone(&ready_c);
                        tokio::spawn(async move {
                            tokio::time::sleep(Duration::from_millis(80)).await;
                            ready_delayed.store(true, Ordering::SeqCst);
                        });
                        Ok(child)
                    },
                    Duration::from_millis(25),
                )
                .await
            }));
        }

        let mut outcomes = Vec::new();
        for t in tasks {
            outcomes.push(t.await.unwrap().unwrap());
        }

        assert_eq!(
            spawn_count.load(Ordering::SeqCst),
            1,
            "concurrent callers must trigger only ONE launch"
        );
        assert_eq!(on_starting_count.load(Ordering::SeqCst), 1);
        assert_eq!(
            outcomes
                .iter()
                .filter(|o| matches!(o, EnsureComfyOutcome::StartedByUs { .. }))
                .count(),
            1
        );
        assert_eq!(
            outcomes
                .iter()
                .filter(|o| matches!(o, EnsureComfyOutcome::AlreadyRunning))
                .count(),
            3
        );

        touch_managed_comfyui();
        assert!(managed_slot().lock().unwrap().is_some());

        stop_managed_comfyui();
        assert!(managed_slot().lock().unwrap().is_none());

        server_handle.abort();
    }

    #[tokio::test]
    async fn detects_and_reuses_running_comfyui_desktop_on_secondary_loopback_port() {
        let _test_guard = launcher_test_lock().lock().await;
        stop_managed_comfyui();

        // Bind a closed primary port (bind then drop so nothing listens on it).
        let closed_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let closed_addr = closed_listener.local_addr().unwrap();
        drop(closed_listener);
        let primary_base = format!("http://{closed_addr}");

        // 1. Secondary port serving valid ComfyUI Desktop system_stats (with "system" & "devices").
        let desktop_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let desktop_addr = desktop_listener.local_addr().unwrap();
        let desktop_app = Router::new().route(
            "/system_stats",
            get(|| async {
                Json(json!({
                    "system": { "os": "nt", "comfyui_version": "0.3.20" },
                    "devices": [{ "name": "cuda:0 NVIDIA GeForce RTX", "type": "cuda" }]
                }))
            }),
        );
        let desktop_handle = tokio::spawn(async move {
            let _ = axum::serve(desktop_listener, desktop_app).await;
        });
        let desktop_base = format!("http://{desktop_addr}");

        let spawn_count = Arc::new(AtomicUsize::new(0));
        let spawn_count_c = Arc::clone(&spawn_count);
        let outcome = ensure_comfyui_running_with_secondary(
            &primary_base,
            Some(&desktop_base),
            Duration::from_secs(3),
            || panic!("should not start ComfyUI when Desktop is already running"),
            || None,
            move |_, _| {
                spawn_count_c.fetch_add(1, Ordering::SeqCst);
                Err("should not spawn".to_string())
            },
            Duration::from_millis(20),
        )
        .await
        .expect("should detect running ComfyUI Desktop on secondary loopback port");

        assert_eq!(
            outcome,
            EnsureComfyOutcome::AlreadyRunningAt(desktop_base.clone())
        );
        assert_eq!(outcome.effective_url(&primary_base), desktop_base.as_str());
        assert_eq!(spawn_count.load(Ordering::SeqCst), 0);
        assert!(!is_managed_comfyui_running());

        // Stopping our managed ComfyUI must NEVER stop a user's Desktop instance.
        stop_managed_comfyui();
        assert!(probe_comfyui_desktop_ready(&desktop_base).await);
        desktop_handle.abort();

        // 2. Unrelated server on secondary port (missing "system"/"devices") must NOT be treated as ComfyUI Desktop.
        let other_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let other_addr = other_listener.local_addr().unwrap();
        let other_app = Router::new().route(
            "/system_stats",
            get(|| async { Json(json!({ "status": "not comfyui" })) }),
        );
        let other_handle = tokio::spawn(async move {
            let _ = axum::serve(other_listener, other_app).await;
        });
        let other_base = format!("http://{other_addr}");
        assert!(!probe_comfyui_desktop_ready(&other_base).await);
        let err = ensure_comfyui_running_with_secondary(
            &primary_base,
            Some(&other_base),
            Duration::from_secs(2),
            || {},
            || None,
            |_, _| Err("should not spawn".to_string()),
            Duration::from_millis(20),
        )
        .await
        .unwrap_err();
        assert!(err.contains("not installed"), "unexpected error: {err}");
        other_handle.abort();
    }
}
