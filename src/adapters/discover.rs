use crate::error::{OsMiniError, Result};
use crate::mounts::RoMount;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AdapterFileConfig {
    #[serde(default)]
    pub overrides: HashMap<String, String>,
    #[serde(default)]
    pub custom: Vec<CustomAdapterConfig>,
    #[serde(default)]
    pub extra_paths: Vec<String>,
    #[serde(default)]
    pub timeouts: HashMap<String, u64>,
    #[serde(default)]
    pub mounts_ro: Vec<RoMount>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CustomAdapterConfig {
    pub name: String,
    pub binary: String,
    #[serde(default)]
    pub candidates: Vec<String>,
    #[serde(default)]
    pub allowed_flags: Vec<String>,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdapterPolicy {
    pub allow_browser: bool,
    pub allow_blender: bool,
    pub allow_custom: bool,
    pub timeout_ms: u64,
    pub stdout_limit: usize,
    pub stderr_limit: usize,
    pub max_output_bytes: usize,
}

impl Default for AdapterPolicy {
    fn default() -> Self {
        Self {
            allow_browser: true,
            allow_blender: true,
            allow_custom: true,
            timeout_ms: 30_000,
            stdout_limit: 2 * 1024 * 1024,
            stderr_limit: 512 * 1024,
            max_output_bytes: 16 * 1024 * 1024,
        }
    }
}

pub fn adapter_config_search_paths(home: &Path) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Ok(explicit) = std::env::var("OSMINIAI_ADAPTERS") {
        paths.push(PathBuf::from(explicit));
    }
    let home_cfg = home.join("adapters.json");
    paths.push(home_cfg.clone());
    if !home_cfg.exists() {
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                let beside = dir.join("adapters.json");
                if beside != home_cfg {
                    paths.push(beside);
                }
            }
        }
    }
    paths
}

pub fn load_adapter_config(home: &Path) -> AdapterFileConfig {
    load_adapter_config_from_paths(&adapter_config_search_paths(home))
}

pub fn load_adapter_config_from_paths(paths: &[PathBuf]) -> AdapterFileConfig {
    for path in paths {
        if let Ok(bytes) = std::fs::read(path) {
            if let Ok(cfg) = serde_json::from_slice::<AdapterFileConfig>(&bytes) {
                return cfg;
            }
        }
    }
    AdapterFileConfig::default()
}

pub fn save_adapter_config(home: &Path, cfg: &AdapterFileConfig) -> Result<()> {
    std::fs::create_dir_all(home)?;
    std::fs::write(home.join("adapters.json"), serde_json::to_vec_pretty(cfg)?)?;
    Ok(())
}

pub fn set_adapter_override(home: &Path, name: &str, binary: &Path) -> Result<AdapterFileConfig> {
    let name = name.trim();
    if name.is_empty() {
        return Err(OsMiniError::Invalid("adapter name is required".into()));
    }
    if !is_executable(binary) && !binary.is_file() && !(cfg!(windows) && binary.symlink_metadata().is_ok()) {
        return Err(OsMiniError::NotFound(format!(
            "adapter binary {}",
            binary.display()
        )));
    }
    let mut cfg = load_adapter_config(home);
    let alias = cfg!(windows)
        && binary.to_string_lossy().to_ascii_lowercase().replace('/', "\\")
            .contains("\\microsoft\\windowsapps\\");
    let stored = if binary.exists() && !alias {
        std::fs::canonicalize(binary)
            .unwrap_or_else(|_| binary.to_path_buf())
            .display()
            .to_string()
    } else {
        binary.display().to_string()
    };
    cfg.overrides.insert(name.to_string(), stored);
    save_adapter_config(home, &cfg)?;
    Ok(cfg)
}

pub fn unset_adapter_override(home: &Path, name: &str) -> Result<AdapterFileConfig> {
    let mut cfg = load_adapter_config(home);
    if cfg.overrides.remove(name).is_none() {
        return Err(OsMiniError::NotFound(format!("adapter override {name}")));
    }
    save_adapter_config(home, &cfg)?;
    Ok(cfg)
}

pub fn find_binary(
    names: &[&str],
    override_path: Option<&Path>,
    extra_paths: &[PathBuf],
    standard_locations: &[PathBuf],
) -> Option<PathBuf> {
    if let Some(path) = override_path {
        if is_executable(path) {
            return Some(path.to_path_buf());
        }
    }
    for dir in extra_paths {
        if let Some(found) = find_in_dir(dir, names) {
            return Some(found);
        }
    }
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            if let Some(found) = find_in_dir(&dir, names) {
                return Some(found);
            }
        }
    }
    for candidate in standard_locations {
        if is_executable(candidate) {
            return Some(candidate.clone());
        }
        if let Some(parent) = candidate.parent() {
            if let Some(name) = candidate.file_name().and_then(|s| s.to_str()) {
                if let Some(found) = find_in_dir(parent, &[name]) {
                    return Some(found);
                }
            }
        }
    }
    None
}

fn find_in_dir(dir: &Path, names: &[&str]) -> Option<PathBuf> {
    for name in names {
        for exe in executable_names(name) {
            let candidate = dir.join(exe);
            if is_executable(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

fn executable_names(name: &str) -> Vec<String> {
    #[cfg(windows)]
    {
        let mut names = vec![name.to_string()];
        if !name.to_ascii_lowercase().ends_with(".exe") {
            names.insert(0, format!("{name}.exe"));
        }
        names
    }
    #[cfg(not(windows))]
    {
        vec![name.to_string()]
    }
}

pub fn is_executable(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.metadata()
            .map(|m| m.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        true
    }
}

pub(super) fn browser_env_override() -> Option<PathBuf> {
    let value = std::env::var("OSMINIAI_BROWSER").ok()?;
    let path = value.trim();
    (!path.is_empty()).then(|| PathBuf::from(path))
}

pub fn browser_standard_locations() -> Vec<PathBuf> {
    let mut out = Vec::new();
    #[cfg(unix)]
    {
        out.extend(
            [
                "/usr/bin/google-chrome",
                "/usr/bin/google-chrome-stable",
                "/usr/bin/chromium",
                "/usr/bin/chromium-browser",
                "/usr/bin/microsoft-edge",
                "/usr/bin/microsoft-edge-stable",
                "/usr/local/bin/google-chrome",
                "/usr/local/bin/chromium",
                "/opt/google/chrome/chrome",
                "/opt/microsoft/msedge/msedge",
                "/snap/bin/chromium",
            ]
            .into_iter()
            .map(PathBuf::from),
        );
    }
    #[cfg(windows)]
    {
        let program_files =
            std::env::var("ProgramFiles").unwrap_or_else(|_| r"C:\Program Files".into());
        let program_files_x86 =
            std::env::var("ProgramFiles(x86)").unwrap_or_else(|_| r"C:\Program Files (x86)".into());
        let local = std::env::var("LOCALAPPDATA").unwrap_or_default();
        out.push(PathBuf::from(format!(
            r"{program_files}\Google\Chrome\Application\chrome.exe"
        )));
        out.push(PathBuf::from(format!(
            r"{program_files_x86}\Google\Chrome\Application\chrome.exe"
        )));
        out.push(PathBuf::from(format!(
            r"{local}\Google\Chrome\Application\chrome.exe"
        )));
        out.push(PathBuf::from(format!(
            r"{program_files}\Microsoft\Edge\Application\msedge.exe"
        )));
        out.push(PathBuf::from(format!(
            r"{program_files_x86}\Microsoft\Edge\Application\msedge.exe"
        )));
        out.push(PathBuf::from(format!(
            r"{program_files}\Chromium\Application\chrome.exe"
        )));
    }
    out
}

pub fn blender_standard_locations() -> Vec<PathBuf> {
    fn scan(out: &mut Vec<PathBuf>, root: &Path, prefix: &str, suffix: &str, exe: &str) {
        for entry in std::fs::read_dir(root).into_iter().flatten().flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with(prefix) && name.ends_with(suffix) && entry.path().is_dir() {
                out.push(entry.path().join(exe));
            }
        }
    }
    let mut out = Vec::new();
    #[cfg(unix)]
    {
        if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
            scan(&mut out, &home, "blender-", "-linux-x64", "blender");
            let local = home.join(".local/share/blender");
            out.push(local.join("blender"));
            scan(&mut out, &local, "", "", "blender");
        }
        scan(&mut out, Path::new("/opt"), "blender-", "", "blender");
        out.extend(
            [
                "/usr/bin/blender",
                "/usr/local/bin/blender",
                "/snap/bin/blender",
                "/opt/blender/blender",
            ]
            .into_iter()
            .map(PathBuf::from),
        );
    }
    #[cfg(windows)]
    {
        if let Some(home) = std::env::var_os("USERPROFILE").map(PathBuf::from) {
            scan(&mut out, &home, "blender-", "-windows-x64", "blender.exe");
        }
        if let Some(local) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
            scan(
                &mut out,
                &local.join("Programs/Blender Foundation"),
                "Blender",
                "",
                "blender.exe",
            );
        }
        let program_files =
            std::env::var("ProgramFiles").unwrap_or_else(|_| r"C:\Program Files".into());
        let foundation = PathBuf::from(format!(r"{program_files}\Blender Foundation"));
        if let Ok(entries) = std::fs::read_dir(&foundation) {
            for entry in entries.flatten() {
                let candidate = entry.path().join("blender.exe");
                out.push(candidate);
            }
        }
        out.push(PathBuf::from(format!(
            r"{program_files}\Blender Foundation\Blender\blender.exe"
        )));
    }
    out
}

pub fn browser_binary_names() -> &'static [&'static str] {
    &[
        "google-chrome",
        "google-chrome-stable",
        "chromium",
        "chromium-browser",
        "microsoft-edge",
        "microsoft-edge-stable",
        "msedge",
        "chrome",
    ]
}

pub fn headless_shell_binary_names() -> &'static [&'static str] {
    &["chrome-headless-shell"]
}

pub fn headless_shell_standard_locations() -> Vec<PathBuf> {
    let mut out = Vec::new();
    #[cfg(unix)]
    {
        out.extend(
            [
                "/usr/bin/chrome-headless-shell",
                "/usr/local/bin/chrome-headless-shell",
            ]
            .into_iter()
            .map(PathBuf::from),
        );
    }
    out.extend(playwright_headless_shell_candidates());
    out
}

pub fn playwright_headless_shell_candidates() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Ok(explicit) = std::env::var("PLAYWRIGHT_BROWSERS_PATH") {
        if !explicit.trim().is_empty() && explicit.trim() != "0" {
            roots.push(PathBuf::from(explicit));
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        roots.push(PathBuf::from(home).join(".cache").join("ms-playwright"));
    }
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        roots.push(PathBuf::from(local).join("ms-playwright"));
    }
    if let Ok(user) = std::env::var("USERPROFILE") {
        roots.push(
            PathBuf::from(user)
                .join("AppData")
                .join("Local")
                .join("ms-playwright"),
        );
    }
    roots.push(PathBuf::from("/ms-playwright"));
    let mut found = Vec::new();
    for root in roots {
        collect_headless_shell_bins(&root, &mut found);
    }
    found
}

fn collect_headless_shell_bins(root: &Path, found: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() {
            if let Some(name) = path.file_name().and_then(|s| s.to_str()) {
                let lower = name.to_ascii_lowercase();
                if lower == "chrome-headless-shell" || lower == "chrome-headless-shell.exe" {
                    found.push(path);
                }
            }
            continue;
        }
        if !path.is_dir() {
            continue;
        }
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if name.contains("headless") || name.contains("chromium") || name.starts_with("chrome") {
            collect_headless_shell_bins(&path, found);
        }
    }
}

pub fn bundled_osminibrowser() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    bundled_osminibrowser_in(dir)
}

pub fn bundled_osminibrowser_in(dir: &Path) -> Option<PathBuf> {
    let browser_dir = dir.join("osminibrowser");
    for name in ["headless_shell", "chrome-headless-shell"] {
        for exe in executable_names(name) {
            let candidate = browser_dir.join(exe);
            if is_executable(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

pub fn blender_binary_names() -> &'static [&'static str] {
    &["blender"]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::tempdir;

    fn write_executable(path: &Path) {
        fs::write(path, b"stub").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(path).unwrap().permissions();
            perms.set_mode(0o755);
            fs::set_permissions(path, perms).unwrap();
        }
    }

    #[test]
    fn bundled_osminibrowser_lookup_found_and_absent() {
        let dir = tempdir().unwrap();
        assert!(bundled_osminibrowser_in(dir.path()).is_none());
        let browser_dir = dir.path().join("osminibrowser");
        fs::create_dir_all(&browser_dir).unwrap();
        let shell = browser_dir.join(if cfg!(windows) {
            "headless_shell.exe"
        } else {
            "headless_shell"
        });
        write_executable(&shell);
        let found = bundled_osminibrowser_in(dir.path()).unwrap();
        assert_eq!(found, shell);
    }

    #[test]
    fn bundled_osminibrowser_accepts_secondary_name() {
        let dir = tempdir().unwrap();
        let browser_dir = dir.path().join("osminibrowser");
        fs::create_dir_all(&browser_dir).unwrap();
        let shell = browser_dir.join(if cfg!(windows) {
            "chrome-headless-shell.exe"
        } else {
            "chrome-headless-shell"
        });
        write_executable(&shell);
        let found = bundled_osminibrowser_in(dir.path()).unwrap();
        assert_eq!(found, shell);
    }

    #[test]
    #[cfg(unix)]
    fn bundled_osminibrowser_rejects_non_executable_files() {
        let dir = tempdir().unwrap();
        let browser_dir = dir.path().join("osminibrowser");
        fs::create_dir_all(&browser_dir).unwrap();
        let shell = browser_dir.join("headless_shell");
        fs::write(&shell, b"not executable").unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(&shell).unwrap().permissions();
            perms.set_mode(0o644);
            fs::set_permissions(&shell, perms).unwrap();
        }
        assert!(bundled_osminibrowser_in(dir.path()).is_none());
    }

    #[test]
    fn finds_override_and_extra_path() {
        let dir = tempdir().unwrap();
        let stub = dir.path().join(if cfg!(windows) {
            "google-chrome.exe"
        } else {
            "google-chrome"
        });
        fs::write(&stub, b"#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(&stub).unwrap().permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&stub, perms).unwrap();
        }
        let found = find_binary(browser_binary_names(), Some(&stub), &[], &[]).unwrap();
        assert_eq!(found, stub);

        let found =
            find_binary(&["google-chrome"], None, &[dir.path().to_path_buf()], &[]).unwrap();
        assert_eq!(found, stub);
    }

    #[test]
    fn finds_chrome_headless_shell_on_extra_path() {
        let dir = tempdir().unwrap();
        let stub = dir.path().join(if cfg!(windows) {
            "chrome-headless-shell.exe"
        } else {
            "chrome-headless-shell"
        });
        fs::write(&stub, b"#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(&stub).unwrap().permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&stub, perms).unwrap();
        }
        let found = find_binary(
            headless_shell_binary_names(),
            None,
            &[dir.path().to_path_buf()],
            &[],
        )
        .unwrap();
        assert_eq!(found, stub);
    }

    #[test]
    fn search_paths_include_home_and_optional_exe_dir() {
        let dir = tempdir().unwrap();
        let paths = adapter_config_search_paths(dir.path());
        assert!(paths.iter().any(|p| p.ends_with("adapters.json")));
        assert_eq!(paths[0], dir.path().join("adapters.json"));
    }

    #[test]
    fn loads_exe_adjacent_config_when_home_missing() {
        let dir = tempdir().unwrap();
        let home = dir.path().join("home");
        fs::create_dir_all(&home).unwrap();
        let beside = dir.path().join("adapters.json");
        fs::write(
            &beside,
            br#"{"overrides":{"blender":"/opt/blender"},"extra_paths":[],"custom":[]}"#,
        )
        .unwrap();
        let cfg = load_adapter_config_from_paths(&[home.join("adapters.json"), beside]);
        assert_eq!(
            cfg.overrides.get("blender").map(String::as_str),
            Some("/opt/blender")
        );
    }

    #[test]
    fn set_and_unset_override_writes_home_config() {
        let dir = tempdir().unwrap();
        let home = dir.path().join("home");
        fs::create_dir_all(&home).unwrap();
        let stub = dir.path().join(if cfg!(windows) {
            "blender.exe"
        } else {
            "blender"
        });
        fs::write(&stub, b"stub").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(&stub).unwrap().permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&stub, perms).unwrap();
        }
        let cfg = set_adapter_override(&home, "blender", &stub).unwrap();
        assert!(cfg.overrides.contains_key("blender"));
        assert!(home.join("adapters.json").exists());
        let cfg = unset_adapter_override(&home, "blender").unwrap();
        assert!(!cfg.overrides.contains_key("blender"));
    }
}
