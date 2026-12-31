//! Shared, read-only detection of programs already installed on this computer.
//!
//! Every screen that says whether a tool is installed (the Tools catalog, the
//! adapters list, AI setup) and every recipe/adapter that runs a tool goes
//! through this module, so the answers agree. Detection never writes, moves or
//! installs anything. Version checks run the program with a version flag and a
//! short timeout, never with arguments that could open a window.

use serde::Serialize;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const CACHE_TTL: Duration = Duration::from_secs(60);
const VERSION_TIMEOUT: Duration = Duration::from_millis(2500);

#[derive(Debug, Clone, Serialize)]
pub struct DetectedProgram {
    pub name: String,
    pub found: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Plain words for where it was found, e.g. "On PATH", "Program Files".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

struct Spec {
    name: &'static str,
    exes: &'static [&'static str],
    version_args: &'static [&'static str],
}

const SPECS: &[Spec] = &[
    Spec { name: "ffmpeg", exes: &["ffmpeg"], version_args: &["-version"] },
    Spec { name: "uv", exes: &["uv"], version_args: &["--version"] },
    Spec { name: "ollama", exes: &["ollama"], version_args: &["--version"] },
    Spec { name: "node", exes: &["node"], version_args: &["--version"] },
    Spec { name: "jq", exes: &["jq"], version_args: &["--version"] },
    Spec { name: "ripgrep", exes: &["rg"], version_args: &["--version"] },
    Spec { name: "yt-dlp", exes: &["yt-dlp"], version_args: &["--version"] },
    Spec { name: "imagemagick", exes: &["magick"], version_args: &["-version"] },
    Spec { name: "blender", exes: &["blender"], version_args: &["--version"] },
    Spec { name: "git", exes: &["git"], version_args: &["--version"] },
    Spec { name: "python", exes: &["python", "python3"], version_args: &["--version"] },
    Spec { name: "chrome", exes: &["chrome", "google-chrome", "chromium", "msedge"], version_args: &["--version"] },
];

static CACHE: Mutex<Option<(Instant, Vec<DetectedProgram>)>> = Mutex::new(None);

fn exe_file(base: &str) -> String {
    if cfg!(windows) { format!("{base}.exe") } else { base.to_string() }
}

fn is_program(path: &Path) -> bool {
    if !path.is_file() { return false; }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.metadata().map(|m| m.permissions().mode() & 0o111 != 0).unwrap_or(false)
    }
    #[cfg(not(unix))]
    { true }
}

fn env_dir(name: &str) -> Option<PathBuf> {
    std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from)
}

fn push_dir(out: &mut Vec<(PathBuf, &'static str)>, dir: PathBuf, label: &'static str, spec: &Spec) {
    for exe in spec.exes {
        out.push((dir.join(exe_file(exe)), label));
    }
}

fn subdirs_starting(root: &Path, prefix: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(entries) = std::fs::read_dir(root) {
        for e in entries.flatten() {
            let n = e.file_name().to_string_lossy().to_ascii_lowercase();
            if n.starts_with(prefix) && e.path().is_dir() {
                out.push(e.path());
            }
        }
    }
    out.sort();
    out.reverse();
    out
}

fn known_locations(spec: &Spec) -> Vec<(PathBuf, &'static str)> {
    let mut out: Vec<(PathBuf, &'static str)> = Vec::new();
    #[cfg(windows)]
    {
        let pf = env_dir("ProgramFiles").unwrap_or_else(|| PathBuf::from(r"C:\Program Files"));
        let pf86 = env_dir("ProgramFiles(x86)").unwrap_or_else(|| PathBuf::from(r"C:\Program Files (x86)"));
        let local = env_dir("LOCALAPPDATA");
        let profile = env_dir("USERPROFILE");
        let program_data = env_dir("ProgramData").unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"));
        if let Some(l) = &local {
            push_dir(&mut out, l.join(r"Microsoft\WinGet\Links"), "winget", spec);
        }
        if let Some(p) = &profile {
            push_dir(&mut out, p.join(r"scoop\shims"), "Scoop", spec);
            push_dir(&mut out, p.join(r".local\bin"), "User folder", spec);
            push_dir(&mut out, p.join(r".cargo\bin"), "Cargo", spec);
        }
        if let Some(s) = env_dir("SCOOP") {
            push_dir(&mut out, s.join("shims"), "Scoop", spec);
        }
        push_dir(&mut out, program_data.join(r"chocolatey\bin"), "Chocolatey", spec);
        match spec.name {
            "ollama" => {
                if let Some(l) = &local {
                    out.push((l.join(r"Programs\Ollama\ollama.exe"), "LocalAppData\\Programs\\Ollama"));
                }
                out.push((pf.join(r"Ollama\ollama.exe"), "Program Files"));
            }
            "node" => {
                out.push((pf.join(r"nodejs\node.exe"), "Program Files"));
                out.push((pf86.join(r"nodejs\node.exe"), "Program Files (x86)"));
            }
            "git" => {
                out.push((pf.join(r"Git\cmd\git.exe"), "Program Files"));
                out.push((pf86.join(r"Git\cmd\git.exe"), "Program Files (x86)"));
                if let Some(l) = &local {
                    out.push((l.join(r"Programs\Git\cmd\git.exe"), "LocalAppData\\Programs"));
                }
            }
            "ffmpeg" => {
                for root in [&pf, &pf86] {
                    for d in subdirs_starting(root, "ffmpeg") {
                        out.push((d.join(r"bin\ffmpeg.exe"), "Program Files"));
                        out.push((d.join("ffmpeg.exe"), "Program Files"));
                    }
                }
                out.push((PathBuf::from(r"C:\ffmpeg\bin\ffmpeg.exe"), "C:\\ffmpeg"));
            }
            "imagemagick" => {
                for root in [&pf, &pf86] {
                    for d in subdirs_starting(root, "imagemagick") {
                        out.push((d.join("magick.exe"), "Program Files"));
                    }
                }
            }
            "blender" => {
                for loc in crate::adapters::discover::blender_standard_locations() {
                    out.push((loc, "Blender Foundation folder"));
                }
                for root in [&pf, &pf86] {
                    out.push((root.join(r"Steam\steamapps\common\Blender\blender.exe"), "Steam"));
                }
                for steam in registry_install_locations("Steam App 365670") {
                    out.push((steam.join("blender.exe"), "Steam"));
                }
                for loc in registry_install_locations("Blender") {
                    out.push((loc.join("blender.exe"), "Windows uninstall list"));
                    out.push((loc, "Windows uninstall list"));
                }
                // Microsoft Store install of Blender. The WindowsApps folder itself
                // cannot be listed by a normal user, so ask Windows for the package folder.
                for d in store_package_locations("BlenderFoundation.Blender") {
                    out.push((d.join("Blender").join("blender.exe"), "Microsoft Store"));
                    out.push((d.join("blender.exe"), "Microsoft Store"));
                }
            }
            "python" => {
                if let Some(l) = &local {
                    for d in subdirs_starting(&l.join(r"Programs\Python"), "python") {
                        out.push((d.join("python.exe"), "LocalAppData\\Programs\\Python"));
                    }
                }
                for d in subdirs_starting(&pf, "python") {
                    out.push((d.join("python.exe"), "Program Files"));
                }
                for d in subdirs_starting(Path::new(r"C:\"), "python") {
                    out.push((d.join("python.exe"), "C:\\"));
                }
            }
            "chrome" => {
                out.push((pf.join(r"Google\Chrome\Application\chrome.exe"), "Program Files"));
                out.push((pf86.join(r"Google\Chrome\Application\chrome.exe"), "Program Files (x86)"));
                if let Some(l) = &local {
                    out.push((l.join(r"Google\Chrome\Application\chrome.exe"), "LocalAppData"));
                }
                out.push((pf86.join(r"Microsoft\Edge\Application\msedge.exe"), "Program Files (x86)"));
                out.push((pf.join(r"Microsoft\Edge\Application\msedge.exe"), "Program Files"));
            }
            _ => {}
        }
        for root in [&pf, &pf86] {
            push_dir(&mut out, root.join(spec.name), "Program Files", spec);
            push_dir(&mut out, root.join(spec.name).join("bin"), "Program Files", spec);
        }
        if let Some(l) = &local {
            push_dir(&mut out, l.join("Programs").join(spec.name), "LocalAppData\\Programs", spec);
        }
    }
    #[cfg(not(windows))]
    {
        let home = env_dir("HOME");
        for (dir, label) in [
            ("/usr/local/bin", "/usr/local/bin"),
            ("/opt/homebrew/bin", "Homebrew"),
            ("/snap/bin", "snap"),
            ("/var/lib/flatpak/exports/bin", "flatpak"),
        ] {
            push_dir(&mut out, PathBuf::from(dir), label, spec);
        }
        if let Some(h) = &home {
            push_dir(&mut out, h.join(".local/bin"), "User folder", spec);
            push_dir(&mut out, h.join(".local/share/flatpak/exports/bin"), "flatpak", spec);
            push_dir(&mut out, h.join(".cargo/bin"), "Cargo", spec);
        }
        match spec.name {
            "blender" => {
                for loc in crate::adapters::discover::blender_standard_locations() {
                    out.push((loc, "Blender folder"));
                }
                out.push((PathBuf::from("/Applications/Blender.app/Contents/MacOS/Blender"), "Applications"));
                if let Some(h) = &home {
                    out.push((h.join("Applications/Blender.app/Contents/MacOS/Blender"), "Applications"));
                    out.push((h.join(".local/share/Steam/steamapps/common/Blender/blender"), "Steam"));
                }
            }
            "chrome" => {
                out.push((PathBuf::from("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"), "Applications"));
            }
            _ => {}
        }
        for d in subdirs_starting(Path::new("/opt"), spec.name) {
            push_dir(&mut out, d.clone(), "/opt", spec);
            push_dir(&mut out, d.join("bin"), "/opt", spec);
        }
    }
    out
}

#[cfg(windows)]
fn registry_query(key: &str) -> String {
    let mut cmd = Command::new("reg");
    cmd.arg("query").arg(key).arg("/s");
    run_capture(cmd, Duration::from_millis(3000)).unwrap_or_default()
}

/// Install folders from Windows uninstall entries whose key or name mentions the needle.
#[cfg(windows)]
fn registry_install_locations(needle: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for root in [
        r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall",
        r"HKLM\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall",
        r"HKCU\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall",
    ] {
        let text = registry_query(root);
        let needle_l = needle.to_ascii_lowercase();
        let mut matched = false;
        for line in text.lines() {
            let t = line.trim();
            let tl = t.to_ascii_lowercase();
            if t.starts_with("HKEY_") {
                matched = tl.contains(&needle_l);
                continue;
            }
            if tl.starts_with("displayname") && tl.contains(&needle_l) {
                matched = true;
            }
            if matched && t.starts_with("InstallLocation") {
                if let Some(idx) = t.find("REG_SZ") {
                    let v = t[idx + 6..].trim().trim_matches('"');
                    if !v.is_empty() {
                        out.push(PathBuf::from(v));
                    }
                }
                matched = false;
            }
        }
    }
    out
}


#[cfg(windows)]
fn store_package_locations(package_name: &str) -> Vec<PathBuf> {
    let mut cmd = Command::new("powershell");
    cmd.args([
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        &format!("(Get-AppxPackage -Name '{package_name}').InstallLocation"),
    ]);
    let text = run_capture(cmd, Duration::from_millis(4000)).unwrap_or_default();
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(PathBuf::from)
        .collect()
}

fn run_capture(mut cmd: Command, timeout: Duration) -> Option<String> {
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let mut child = cmd.spawn().ok()?;
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {
                if start.elapsed() > timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(_) => return None,
        }
    }
    let out = child.wait_with_output().ok()?;
    let mut text = String::from_utf8_lossy(&out.stdout).to_string();
    if text.trim().is_empty() {
        text = String::from_utf8_lossy(&out.stderr).to_string();
    }
    Some(text)
}

fn version_of(spec: &Spec, path: &Path) -> Option<String> {
    // Chrome and Edge on Windows ignore --version and open a window. Never launch them.
    if spec.name == "chrome" {
        return None;
    }
    let mut cmd = Command::new(path);
    cmd.args(spec.version_args);
    let text = run_capture(cmd, VERSION_TIMEOUT)?;
    let line = text.lines().map(str::trim).find(|l| !l.is_empty())?;
    Some(line.chars().filter(|c| !c.is_control()).take(120).collect())
}

fn find_on_path(spec: &Spec) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        for exe in spec.exes {
            let candidate = dir.join(exe_file(exe));
            if is_program(&candidate) {
                if cfg!(windows) && candidate.to_string_lossy().to_ascii_lowercase().contains("windowsapps") {
                    continue;
                }
                return Some(candidate);
            }
        }
    }
    None
}

fn detect_uncached(spec: &Spec) -> DetectedProgram {
    let mut hit: Option<(PathBuf, &'static str)> = find_on_path(spec).map(|p| (p, "On PATH"));
    if hit.is_none() {
        for (candidate, label) in known_locations(spec) {
            if is_program(&candidate) {
                hit = Some((candidate, label));
                break;
            }
        }
    }
    match hit {
        Some((path, label)) => DetectedProgram {
            name: spec.name.into(),
            found: true,
            version: version_of(spec, &path),
            path: Some(path.display().to_string()),
            source: Some(label.to_string()),
        },
        None => DetectedProgram { name: spec.name.into(), found: false, path: None, version: None, source: None },
    }
}

/// Detect every known program. Results are cached for a minute unless rescan is true.
pub fn detect_all(rescan: bool) -> Vec<DetectedProgram> {
    if !rescan {
        if let Ok(guard) = CACHE.lock() {
            if let Some((at, items)) = guard.as_ref() {
                if at.elapsed() < CACHE_TTL {
                    return items.clone();
                }
            }
        }
    }
    let items: Vec<DetectedProgram> = std::thread::scope(|scope| {
        let handles: Vec<_> = SPECS.iter().map(|s| scope.spawn(move || detect_uncached(s))).collect();
        handles.into_iter().filter_map(|h| h.join().ok()).collect()
    });
    if let Ok(mut guard) = CACHE.lock() {
        *guard = Some((Instant::now(), items.clone()));
    }
    items
}

pub fn detect(name: &str) -> Option<DetectedProgram> {
    detect_all(false).into_iter().find(|d| d.name == name)
}

/// Path of a detected program, if it is on this computer.
pub fn detected_path(name: &str) -> Option<PathBuf> {
    detect(name).filter(|d| d.found).and_then(|d| d.path).map(PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_a_program_placed_on_path() {
        let tmp = tempfile::tempdir().unwrap();
        let bin = tmp.path().join(exe_file("jq"));
        std::fs::write(&bin, b"x").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let spec = SPECS.iter().find(|s| s.name == "jq").unwrap();
        let old = std::env::var_os("PATH");
        std::env::set_var("PATH", tmp.path());
        let found = find_on_path(spec);
        match old {
            Some(v) => std::env::set_var("PATH", v),
            None => std::env::remove_var("PATH"),
        }
        assert_eq!(found.as_deref(), Some(bin.as_path()));
    }

    #[test]
    fn version_check_times_out_instead_of_hanging() {
        let cmd = if cfg!(windows) {
            let mut c = Command::new("cmd");
            c.args(["/C", "ping -n 6 127.0.0.1 >NUL"]);
            c
        } else {
            let mut c = Command::new("sleep");
            c.arg("5");
            c
        };
        let start = Instant::now();
        let out = run_capture(cmd, Duration::from_millis(400));
        assert!(out.is_none());
        assert!(start.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn every_catalog_tool_has_a_detection_spec() {
        for entry in crate::tools::builtin_catalog() {
            assert!(SPECS.iter().any(|s| s.name == entry.name), "no detection spec for {}", entry.name);
        }
    }
}
