use serde::{Deserialize, Serialize};
use std::path::PathBuf;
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
            timeout_ms: 5_000,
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
        cmds.push("cmd".into());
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
