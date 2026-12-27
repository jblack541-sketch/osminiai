use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Capabilities {
    pub vfs_read: bool,
    pub vfs_write: bool,
    pub allow_net: bool,
    pub allow_exec: bool,
    pub allow_wasm: bool,
    pub allow_snapshot: bool,
    pub allow_memory: bool,
    pub allow_adapters: bool,
}

impl Capabilities {
    pub fn all() -> Self {
        Self {
            vfs_read: true,
            vfs_write: true,
            allow_net: true,
            allow_exec: true,
            allow_wasm: true,
            allow_snapshot: true,
            allow_memory: true,
            allow_adapters: true,
        }
    }

    pub fn read_only() -> Self {
        Self {
            vfs_read: true,
            vfs_write: false,
            allow_net: false,
            allow_exec: false,
            allow_wasm: false,
            allow_snapshot: false,
            allow_memory: true,
            allow_adapters: false,
        }
    }
}

impl Default for Capabilities {
    fn default() -> Self {
        Self::all()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NativePolicy {
    pub allowlist: Vec<String>,
    pub denylist: Vec<String>,
    pub timeout_ms: u64,
    pub stdout_limit: usize,
    pub stderr_limit: usize,
}

/// Default limit for foreground native commands (10 minutes). Host settings can change it
/// (0 disables). Background commands started with `native_start` are not subject to it.
pub const DEFAULT_NATIVE_TIMEOUT_MS: u64 = 10 * 60 * 1000;

impl Default for NativePolicy {
    fn default() -> Self {
        Self {
            allowlist: default_native_allowlist(),
            denylist: vec![
                "rm".into(),
                "del".into(),
                "format".into(),
                "shutdown".into(),
                "reboot".into(),
                "mkfs".into(),
                "dd".into(),
                "sudo".into(),
                "su".into(),
            ],
            timeout_ms: DEFAULT_NATIVE_TIMEOUT_MS,
            stdout_limit: 256 * 1024,
            stderr_limit: 256 * 1024,
        }
    }
}

fn default_native_allowlist() -> Vec<String> {
    let cmds = vec![
        "echo".into(),
        "hostname".into(),
        "whoami".into(),
        "uname".into(),
        "pwd".into(),
        "true".into(),
        "false".into(),
        "sleep".into(),
        "cat".into(),
        "head".into(),
        "wc".into(),
        "ls".into(),
        "dir".into(),
        "type".into(),
        "ver".into(),
        "where".into(),
        "ping".into(),
    ];
    #[cfg(windows)]
    {
        let mut cmds = cmds;
        // cmd is an unrestricted shell. It requires an explicit host rule.
        cmds.push("hostname.exe".into());
        cmds
    }
    #[cfg(not(windows))]
    {
        cmds
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HttpPolicy {
    pub allow_domains: Vec<String>,
    pub block_domains: Vec<String>,
    pub timeout_ms: u64,
    pub max_response_bytes: usize,
    pub max_redirects: usize,
}

impl Default for HttpPolicy {
    fn default() -> Self {
        Self {
            allow_domains: vec!["*".into()],
            block_domains: Vec::new(),
            timeout_ms: 10_000,
            max_response_bytes: 2 * 1024 * 1024,
            max_redirects: 5,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WasmLimits {
    pub fuel: u64,
    pub memory_bytes: usize,
    pub timeout_ms: u64,
    pub stdout_limit: usize,
}

impl Default for WasmLimits {
    fn default() -> Self {
        Self {
            fuel: 50_000_000,
            memory_bytes: 16 * 1024 * 1024,
            timeout_ms: 5_000,
            stdout_limit: 256 * 1024,
        }
    }
}

#[derive(Debug, Clone)]
pub struct KernelConfig {
    pub home: PathBuf,
    pub memory_only: bool,
    pub bind: String,
    pub workers: usize,
    pub native: NativePolicy,
    pub http: HttpPolicy,
    pub wasm: WasmLimits,
    pub adapters: crate::adapters::discover::AdapterPolicy,
    pub default_session: String,
}

impl KernelConfig {
    pub fn new(home: PathBuf) -> Self {
        Self {
            home,
            memory_only: false,
            bind: "127.0.0.1:7420".into(),
            workers: 4,
            native: NativePolicy::default(),
            http: HttpPolicy::default(),
            wasm: WasmLimits::default(),
            adapters: crate::adapters::discover::AdapterPolicy::default(),
            default_session: "default".into(),
        }
    }

    pub fn http_timeout(&self) -> Duration {
        Duration::from_millis(self.http.timeout_ms)
    }
}

pub fn default_home() -> PathBuf {
    if let Ok(home) = std::env::var("OSMINIAI_HOME") {
        return PathBuf::from(home);
    }
    std::env::current_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
        .join(".osminiai")
}

/// Where a `osminiai host ...` home came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostHomeSource {
    Flag,
    Env,
    RunningApp,
    ExecutableDir,
    CurrentDir,
}

impl HostHomeSource {
    pub fn describe(self) -> &'static str {
        match self {
            Self::Flag => "from --home",
            Self::Env => "from OSMINIAI_HOME",
            Self::RunningApp => "the running OSminiAI app or dashboard",
            Self::ExecutableDir => "beside the osminiai executable",
            Self::CurrentDir => "in the current folder",
        }
    }
}

/// Home edited by `osminiai host`: `--home`, then `OSMINIAI_HOME`, then the home advertised
/// by a live desktop app or dashboard, then `<executable dir>/.osminiai` when that folder
/// exists (the installed app layout), then `./.osminiai`. Other commands use [`default_home`].
pub fn host_home(explicit: Option<PathBuf>) -> (PathBuf, HostHomeSource) {
    resolve_host_home(
        explicit,
        std::env::var_os("OSMINIAI_HOME"),
        crate::companion::discovery::running_app_home,
        std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(Path::to_path_buf)),
        std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
    )
}

fn resolve_host_home(
    explicit: Option<PathBuf>,
    env_home: Option<std::ffi::OsString>,
    running_app: impl FnOnce() -> Option<PathBuf>,
    exe_dir: Option<PathBuf>,
    cwd: PathBuf,
) -> (PathBuf, HostHomeSource) {
    if let Some(home) = explicit {
        return (home, HostHomeSource::Flag);
    }
    if let Some(home) = env_home.filter(|v| !v.is_empty()) {
        return (home.into(), HostHomeSource::Env);
    }
    if let Some(home) = running_app() {
        return (home, HostHomeSource::RunningApp);
    }
    if let Some(home) = exe_dir
        .filter(|dir| !dir.as_os_str().is_empty())
        .map(|dir| dir.join(".osminiai"))
        .filter(|home| home.is_dir())
    {
        return (home, HostHomeSource::ExecutableDir);
    }
    (cwd.join(".osminiai"), HostHomeSource::CurrentDir)
}

#[cfg(test)]
mod host_home_tests {
    use super::*;

    #[test]
    fn host_home_resolution_order() {
        let temp = tempfile::tempdir().unwrap();
        let app = temp.path().join("app");
        let exe = temp.path().join("install");
        let cwd = temp.path().join("elsewhere");
        std::fs::create_dir_all(exe.join(".osminiai")).unwrap();
        let running = || Some(app.clone());
        let none = || None;
        let resolve = |flag: Option<&str>, env: Option<&str>, app: &dyn Fn() -> Option<PathBuf>, exe: Option<&Path>| {
            resolve_host_home(
                flag.map(PathBuf::from),
                env.map(Into::into),
                app,
                exe.map(Path::to_path_buf),
                cwd.clone(),
            )
        };
        assert_eq!(
            resolve(Some("/flag"), Some("/env"), &running, Some(&exe)),
            (PathBuf::from("/flag"), HostHomeSource::Flag)
        );
        assert_eq!(
            resolve(None, Some("/env"), &running, Some(&exe)),
            (PathBuf::from("/env"), HostHomeSource::Env)
        );
        assert_eq!(
            resolve(None, Some(""), &running, Some(&exe)),
            (app.clone(), HostHomeSource::RunningApp)
        );
        assert_eq!(
            resolve(None, None, &none, Some(&exe)),
            (exe.join(".osminiai"), HostHomeSource::ExecutableDir)
        );
        // An executable folder without a home falls through to the current folder.
        assert_eq!(
            resolve(None, None, &none, Some(&cwd)),
            (cwd.join(".osminiai"), HostHomeSource::CurrentDir)
        );
        assert_eq!(
            resolve(None, None, &none, None),
            (cwd.join(".osminiai"), HostHomeSource::CurrentDir)
        );
    }

    #[test]
    fn running_app_is_not_consulted_when_home_is_explicit() {
        let probe = || -> Option<PathBuf> { panic!("discovery must not be read") };
        resolve_host_home(Some("/flag".into()), None, probe, None, ".".into());
        resolve_host_home(None, Some("/env".into()), probe, None, ".".into());
    }
}
