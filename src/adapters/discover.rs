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

pub fn load_adapter_config(home: &Path) -> AdapterFileConfig {
    let mut paths = Vec::new();
    if let Ok(explicit) = std::env::var("OSMINIAI_ADAPTERS") {
        paths.push(PathBuf::from(explicit));
    }
    paths.push(home.join("adapters.json"));
    for path in paths {
        if let Ok(bytes) = std::fs::read(&path) {
            if let Ok(cfg) = serde_json::from_slice::<AdapterFileConfig>(&bytes) {
                return cfg;
            }
        }
    }
    AdapterFileConfig::default()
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
    let mut out = Vec::new();
    #[cfg(unix)]
    {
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

pub fn blender_binary_names() -> &'static [&'static str] {
    &["blender"]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::tempdir;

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
}
