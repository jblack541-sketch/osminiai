//! Shared, read-only detection of programs already installed on this computer.
//!
//! Every screen that says whether a tool is installed (the Tools catalog, the
//! adapters list, AI setup) and every recipe/adapter that runs a tool goes
//! through this module, so the answers agree. Detection never writes, moves or
//! installs anything. Version checks run the program with a version flag and a
//! short timeout, never with arguments that could open a window.

use serde::Serialize;
use std::collections::HashMap;
use std::io::Read;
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
    /// True only after a headless launch check passed.
    pub runnable: bool,
    /// Plain-language explanation when the program was found but cannot be started.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub launch_error: Option<String>,
}

type CheckResult = Result<Option<String>, String>;
static PATH_CHECKS: Mutex<Option<HashMap<(String, PathBuf), (Instant, CheckResult)>>> = Mutex::new(None);
#[cfg(windows)]
static REGISTRY_CACHE: Mutex<Option<HashMap<String, (Instant, String)>>> = Mutex::new(None);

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
    #[cfg(windows)]
    {
        // App execution aliases are reparse points; launching them resolves the app.
        if is_execution_alias(path) {
            if let Ok(m) = std::fs::symlink_metadata(path) {
                return !m.is_dir();
            }
        }
    }
    if !path.is_file() { return false; }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.metadata().map(|m| m.permissions().mode() & 0o111 != 0).unwrap_or(false)
    }
    #[cfg(not(unix))]
    { true }
}

fn normalized(path: &Path) -> String {
    path.to_string_lossy().replace('/', "\\").to_ascii_lowercase()
}

fn is_execution_alias(path: &Path) -> bool {
    normalized(path).contains("\\microsoft\\windowsapps\\")
}

fn is_store_path(path: &Path) -> bool {
    normalized(path).contains("\\windowsapps\\")
}

/// Microsoft Store Blender is started through its launcher, which waits for
/// background Blender but does not forward its output.
pub fn is_silent_blender_launcher(path: &Path) -> bool {
    cfg!(windows)
        && path
            .file_name()
            .map(|n| n.to_string_lossy().eq_ignore_ascii_case("blender-launcher.exe"))
            .unwrap_or(false)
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
                // Unpacked portable copies in common download and tools folders.
                let mut portable_roots: Vec<PathBuf> = vec![
                    PathBuf::from(r"C:\"),
                    PathBuf::from(r"C:\tools"),
                    PathBuf::from(r"C:\AI"),
                    PathBuf::from(r"C:\AI\tools"),
                ];
                if let Some(p) = &profile {
                    portable_roots.push(p.clone());
                    portable_roots.push(p.join("Downloads"));
                    portable_roots.push(p.join("Desktop"));
                    portable_roots.push(p.join(r"scoop\apps"));
                    portable_roots.push(p.join("tools"));
                }
                if let Some(l) = &local {
                    portable_roots.push(l.join("Programs"));
                    portable_roots.push(l.join(r"Microsoft\WinGet\Packages"));
                }
                for root in portable_roots {
                    let mut dirs = subdirs_starting(&root, "blender");
                    if root.file_name().map(|n| n.to_string_lossy().eq_ignore_ascii_case("Packages")).unwrap_or(false) {
                        dirs = subdirs_starting(&root, "blenderf");
                    }
                    for d in dirs {
                        out.push((d.join("blender.exe"), "Portable Blender folder"));
                        out.push((d.join(r"current\blender.exe"), "Portable Blender folder"));
                        out.push((d.join(r"Blender\blender.exe"), "Portable Blender folder"));
                        for nested in subdirs_starting(&d, "blender") {
                            out.push((nested.join("blender.exe"), "Portable Blender folder"));
                        }
                    }
                }
                // Microsoft Store install of Blender. The WindowsApps folder itself
                // cannot be listed by a normal user, so ask Windows for the package folder.
                let packages = store_package_locations("BlenderFoundation.Blender");
                let mut aliases = Vec::new();
                for d in &packages {
                    out.push((d.join("Blender").join("blender.exe"), "Microsoft Store"));
                    out.push((d.join("blender.exe"), "Microsoft Store"));
                    if let Ok(manifest) = std::fs::read_to_string(d.join("AppxManifest.xml")) {
                        aliases.extend(manifest_aliases(&manifest));
                    }
                }
                if !packages.is_empty() {
                    aliases.push("blender.exe".into());
                    aliases.push("blender-launcher.exe".into());
                }
                if let Some(l) = &local {
                    let alias_dir = l.join(r"Microsoft\WindowsApps");
                    if let Ok(entries) = std::fs::read_dir(&alias_dir) {
                        let mut found: Vec<String> = entries.flatten()
                            .map(|e| e.file_name().to_string_lossy().to_string())
                            .filter(|n| {
                                let n = n.to_ascii_lowercase();
                                n.starts_with("blender") && n.ends_with(".exe")
                            })
                            .collect();
                        found.sort();
                        aliases.extend(found);
                    }
                    for alias in aliases {
                        out.push((alias_dir.join(alias), "Microsoft Store"));
                    }
                }
                for d in &packages {
                    out.push((d.join(r"Blender\blender-launcher.exe"), "Microsoft Store"));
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
            // Other Store/MSIX programs expose app execution aliases here.
            // Each one still has to pass the launch check.
            if spec.name != "blender" && spec.name != "python" {
                push_dir(&mut out, l.join(r"Microsoft\WindowsApps"), "Microsoft Store", spec);
            }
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
    static QUERY_LOCK: Mutex<()> = Mutex::new(());
    let _guard = QUERY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if let Ok(guard) = REGISTRY_CACHE.lock() {
        if let Some((at, text)) = guard.as_ref().and_then(|m| m.get(key)) {
            if at.elapsed() < CACHE_TTL {
                return text.clone();
            }
        }
    }
    let mut cmd = Command::new("reg");
    cmd.arg("query").arg(key).arg("/s");
    let text = run_capture(cmd, Duration::from_millis(3000)).unwrap_or_default();
    if let Ok(mut guard) = REGISTRY_CACHE.lock() {
        guard.get_or_insert_with(HashMap::new).insert(key.to_string(), (Instant::now(), text.clone()));
    }
    text
}

#[cfg(any(windows, test))]
fn manifest_aliases(manifest: &str) -> Vec<String> {
    let mut aliases = Vec::new();
    for part in manifest.split("Alias=\"").skip(1) {
        if let Some((alias, _)) = part.split_once('"') {
            let lower = alias.to_ascii_lowercase();
            if lower.starts_with("blender") && lower.ends_with(".exe")
                && !alias.contains(['/', '\\']) && !aliases.contains(&alias.to_string()) {
                aliases.push(alias.to_string());
            }
        }
    }
    aliases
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
    let dirs: Vec<PathBuf> = text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(PathBuf::from)
        .collect();
    if package_name == "BlenderFoundation.Blender" {
        if let Ok(mut guard) = STORE_VERSION.lock() {
            *guard = dirs.first().cloned();
        }
    }
    dirs
}

struct Probe {
    success: bool,
    code: Option<i32>,
    text: String,
}

fn probe(mut cmd: Command, timeout: Duration) -> Result<Probe, String> {
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    fn drain<R: Read + Send + 'static>(pipe: Option<R>) -> std::sync::mpsc::Receiver<Vec<u8>> {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut kept = Vec::new();
            if let Some(mut pipe) = pipe {
                let mut buf = [0u8; 8192];
                while let Ok(n) = pipe.read(&mut buf) {
                    if n == 0 { break; }
                    let room = (8 * 1024 * 1024usize).saturating_sub(kept.len());
                    kept.extend_from_slice(&buf[..n.min(room)]);
                }
            }
            let _ = tx.send(kept);
        });
        rx
    }
    let stdout = drain(child.stdout.take());
    let stderr = drain(child.stderr.take());
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if start.elapsed() > timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("the launch check timed out".into());
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(e) => return Err(e.to_string()),
        }
    };
    let wait = Duration::from_millis(500);
    let out = stdout.recv_timeout(wait).unwrap_or_default();
    let err = stderr.recv_timeout(wait).unwrap_or_default();
    let mut text = String::from_utf8_lossy(&out).to_string();
    if text.trim().is_empty() {
        text = String::from_utf8_lossy(&err).to_string();
    }
    Ok(Probe { success: status.success(), code: status.code(), text })
}

#[cfg(any(windows, test))]
fn run_capture(cmd: Command, timeout: Duration) -> Option<String> {
    probe(cmd, timeout).ok().map(|p| p.text)
}

fn first_line(text: &str) -> Option<String> {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty())?;
    Some(line.chars().filter(|c| !c.is_control()).take(120).collect())
}

fn package_version(path: &Path) -> Option<String> {
    for part in path.components() {
        let p = part.as_os_str().to_string_lossy();
        if p.to_ascii_lowercase().starts_with("blenderfoundation.blender_") {
            let version = p.split('_').nth(1)?;
            let short = version.strip_suffix(".0").unwrap_or(version);
            return Some(format!("Blender {short}"));
        }
    }
    #[cfg(windows)]
    if is_silent_blender_launcher(path) {
        if let Some(dir) = STORE_VERSION.lock().ok().and_then(|g| g.clone()) {
            return package_version(&dir);
        }
    }
    None
}

#[cfg(windows)]
static STORE_VERSION: Mutex<Option<PathBuf>> = Mutex::new(None);

/// Run a short, headless check. A program counts as usable only if it passes.
fn launch_check(spec: &Spec, path: &Path) -> CheckResult {
    let mut cmd = Command::new(path);
    if spec.name == "chrome" && cfg!(windows) {
        // Chrome and Edge on Windows ignore --version and may open a window.
        let profile = tempfile::tempdir().map_err(|e| e.to_string())?;
        cmd.args(["--headless=new", "--disable-gpu", "--no-first-run", "--no-default-browser-check"])
            .arg(format!("--user-data-dir={}", profile.path().display()))
            .args(["--dump-dom", "about:blank"]);
        let result = probe(cmd, Duration::from_millis(6000));
        drop(profile);
        let result = result?;
        if result.success && result.text.to_ascii_lowercase().contains("<html") {
            let version = path.parent().and_then(|dir| {
                let mut versions: Vec<String> = std::fs::read_dir(dir).ok()?.flatten()
                    .filter(|e| e.path().is_dir())
                    .map(|e| e.file_name().to_string_lossy().to_string())
                    .filter(|n| n.split('.').count() == 4 && n.split('.').all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit())))
                    .collect();
                versions.sort_by_key(|v| v.split('.').map(|p| p.parse::<u64>().unwrap_or(0)).collect::<Vec<_>>());
                versions.pop()
            });
            return Ok(version);
        }
        return Err(format!("the headless browser check failed (exit {})", exit_text(result.code)));
    }
    let silent = spec.name == "blender" && is_silent_blender_launcher(path);
    let store_alias = spec.name == "blender" && cfg!(windows) && is_store_path(path)
        && is_execution_alias(path);
    if silent || store_alias {
        // A distinctive exit code proves that Blender itself ran in background mode,
        // even though the launcher discards its output. Nothing is written.
        cmd.args([
            "-b",
            "--factory-startup",
            "--disable-autoexec",
            "--python-expr",
            "import bpy, os; os._exit(37)",
        ]);
        let result = probe(cmd, Duration::from_millis(8000))?;
        if result.code == Some(37) {
            return Ok(package_version(path));
        }
        return Err(format!("Blender did not finish a background check (exit {})", exit_text(result.code)));
    }
    cmd.args(spec.version_args);
    let timeout = if spec.name == "blender" { Duration::from_millis(5000) } else { VERSION_TIMEOUT };
    let result = probe(cmd, timeout)?;
    let line = first_line(&result.text);
    if !result.success {
        // Some Ollama versions print their client version and exit nonzero when the server is off.
        let ollama_client = spec.name == "ollama"
            && result.text.to_ascii_lowercase().contains("ollama version is");
        if !ollama_client {
            return Err(format!("the version check failed (exit {})", exit_text(result.code)));
        }
    }
    match line {
        Some(line) => {
            if spec.name == "ollama" {
                if let Some(v) = result.text.lines().find(|l| l.to_ascii_lowercase().contains("ollama version")) {
                    return Ok(first_line(v));
                }
            }
            Ok(Some(line))
        }
        None => Err("the program exited without reporting a version".into()),
    }
}

fn exit_text(code: Option<i32>) -> String {
    code.map(|c| c.to_string()).unwrap_or_else(|| "unknown".into())
}

fn cached_launch_check(spec: &Spec, path: &Path) -> CheckResult {
    let key = (spec.name.to_string(), path.to_path_buf());
    if let Ok(guard) = PATH_CHECKS.lock() {
        if let Some((at, result)) = guard.as_ref().and_then(|m| m.get(&key)) {
            if at.elapsed() < CACHE_TTL {
                return result.clone();
            }
        }
    }
    let result = launch_check(spec, path);
    if let Ok(mut guard) = PATH_CHECKS.lock() {
        guard.get_or_insert_with(HashMap::new).insert(key, (Instant::now(), result.clone()));
    }
    result
}

/// Check a path found by an adapter's own lookup. Programs outside the shared
/// detector (user-defined custom adapters) keep their existing behavior.
pub fn adapter_can_run(name: &str, path: &Path) -> bool {
    let name = if name == "browser" { "chrome" } else { name };
    let Some(spec) = SPECS.iter().find(|s| s.name == name) else { return true; };
    cached_launch_check(spec, path).is_ok()
}

fn unavailable_message(spec: &Spec, path: &Path, source: &str, reason: &str) -> String {
    if source == "Microsoft Store" || (cfg!(windows) && is_store_path(path)) {
        "Found on this PC (Microsoft Store version) — other programs can't start it".to_string()
    } else {
        format!("Found on this PC — OSminiAI couldn't start {} ({})", spec.name, reason)
    }
}

fn path_candidates(spec: &Spec) -> Vec<(PathBuf, &'static str)> {
    let mut out = Vec::new();
    let Some(path) = std::env::var_os("PATH") else { return out; };
    for dir in std::env::split_paths(&path) {
        for exe in spec.exes {
            let candidate = dir.join(exe_file(exe));
            if is_program(&candidate) {
                if cfg!(windows) && candidate.to_string_lossy().to_ascii_lowercase().contains("windowsapps") {
                    continue;
                }
                out.push((candidate, "On PATH"));
            }
        }
    }
    out
}

#[cfg(test)]
fn find_on_path(spec: &Spec) -> Option<PathBuf> {
    path_candidates(spec).into_iter().next().map(|(p, _)| p)
}

fn choose_program(
    spec: &Spec,
    candidates: impl IntoIterator<Item = (PathBuf, &'static str)>,
    mut check: impl FnMut(&Spec, &Path) -> CheckResult,
    mut exists: impl FnMut(&Path) -> bool,
) -> DetectedProgram {
    let mut seen: Vec<PathBuf> = Vec::new();
    let mut unavailable: Option<DetectedProgram> = None;
    let mut failed = 0;
    for (path, label) in candidates {
        if seen.contains(&path) || !exists(&path) {
            continue;
        }
        seen.push(path.clone());
        match check(spec, &path) {
            Ok(version) => {
                return DetectedProgram {
                    name: spec.name.into(),
                    found: true,
                    path: Some(path.display().to_string()),
                    version,
                    source: Some(label.to_string()),
                    runnable: true,
                    launch_error: None,
                };
            }
            Err(reason) => {
                failed += 1;
                let message = unavailable_message(spec, &path, label, &reason);
                let replace = match &unavailable {
                    None => true,
                    Some(prev) => label == "Microsoft Store"
                        && prev.source.as_deref() != Some("Microsoft Store"),
                };
                if replace {
                    unavailable = Some(DetectedProgram {
                        name: spec.name.into(),
                        found: true,
                        path: Some(path.display().to_string()),
                        version: if cfg!(windows) { package_version(&path) } else { None },
                        source: Some(label.to_string()),
                        runnable: false,
                        launch_error: Some(message),
                    });
                }
            }
        }
        // Bound the time spent on a machine with several broken copies.
        if failed >= 8 {
            break;
        }
    }
    unavailable.unwrap_or_else(|| DetectedProgram {
        name: spec.name.into(),
        found: false,
        path: None,
        version: None,
        source: None,
        runnable: false,
        launch_error: None,
    })
}

fn detect_uncached(spec: &Spec) -> DetectedProgram {
    // Known locations (some of which query Windows) are only read if PATH has no working copy.
    let path_hits = path_candidates(spec);
    let first = choose_program(spec, path_hits, cached_launch_check, is_program);
    if first.runnable {
        return first;
    }
    let known = known_locations(spec);
    let second = choose_program(spec, known, cached_launch_check, is_program);
    if second.found {
        second
    } else {
        first
    }
}

static SCAN_LOCK: Mutex<()> = Mutex::new(());

/// Detect every known program. Results are cached for a minute unless rescan is true.
pub fn detect_all(rescan: bool) -> Vec<DetectedProgram> {
    let cached = || -> Option<Vec<DetectedProgram>> {
        if rescan { return None; }
        let guard = CACHE.lock().ok()?;
        let (at, items) = guard.as_ref()?;
        (at.elapsed() < CACHE_TTL).then(|| items.clone())
    };
    if let Some(items) = cached() {
        return items;
    }
    let _scan = SCAN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(items) = cached() {
        return items;
    }
    if rescan {
        if let Ok(mut guard) = PATH_CHECKS.lock() {
            *guard = None;
        }
        #[cfg(windows)]
        if let Ok(mut guard) = REGISTRY_CACHE.lock() {
            *guard = None;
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

/// Path of a detected program that passed its launch check.
pub fn detected_path(name: &str) -> Option<PathBuf> {
    detect(name)
        .filter(|d| d.found && d.runnable)
        .and_then(|d| d.path)
        .map(PathBuf::from)
}

/// Plain message for adapters when a program is present but cannot be started.
pub fn unavailable_for(name: &str) -> Option<String> {
    if !SPECS.iter().any(|s| s.name == name) {
        return None;
    }
    let d = detect(name)?;
    if d.found && !d.runnable {
        let message = d.launch_error.unwrap_or_else(|| "Found on this PC — other programs can't start it".into());
        return Some(format!("{message}. Install a portable copy of {} in Tools.", d.name));
    }
    None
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
    fn manifest_lists_blender_execution_aliases() {
        let manifest = r#"<uap3:AppExecutionAlias><desktop:ExecutionAlias Alias="blender-launcher.exe" /></uap3:AppExecutionAlias>"#;
        assert_eq!(manifest_aliases(manifest), vec!["blender-launcher.exe"]);
    }

    #[test]
    fn skips_a_copy_that_cannot_start_and_uses_the_next_one() {
        let spec = SPECS.iter().find(|s| s.name == "blender").unwrap();
        let bad = PathBuf::from("blocked-blender");
        let good = PathBuf::from("working-blender");
        let d = choose_program(
            spec,
            vec![(bad.clone(), "Microsoft Store"), (good.clone(), "Portable Blender folder")],
            |_, p| if p == bad { Err("Access is denied".into()) } else { Ok(Some("Blender 5.3.1".into())) },
            |_| true,
        );
        assert!(d.found && d.runnable);
        assert_eq!(d.path.as_deref(), Some(good.to_str().unwrap()));
        assert!(d.launch_error.is_none());
    }

    #[test]
    fn reports_store_copy_when_no_launch_route_works() {
        let spec = SPECS.iter().find(|s| s.name == "blender").unwrap();
        let d = choose_program(
            spec,
            vec![(PathBuf::from("store-blender"), "Microsoft Store")],
            |_, _| Err("Access is denied".into()),
            |_| true,
        );
        assert!(d.found);
        assert!(!d.runnable);
        assert_eq!(
            d.launch_error.as_deref(),
            Some("Found on this PC (Microsoft Store version) — other programs can't start it")
        );
    }

    #[cfg(unix)]
    #[test]
    fn launch_check_requires_success_and_version_output() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let spec = SPECS.iter().find(|s| s.name == "jq").unwrap();
        for (name, body, ok) in [
            ("good", "#!/bin/sh\necho jq-1.7\n", true),
            ("failed", "#!/bin/sh\necho broken\nexit 3\n", false),
            ("silent", "#!/bin/sh\nexit 0\n", false),
            ("invalid", "not an executable format", false),
        ] {
            let p = tmp.path().join(name);
            std::fs::write(&p, body).unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
            let result = launch_check(spec, &p);
            assert_eq!(result.is_ok(), ok, "{name}: {result:?}");
        }
    }

    #[test]
    fn every_catalog_tool_has_a_detection_spec() {
        for entry in crate::tools::builtin_catalog() {
            assert!(SPECS.iter().any(|s| s.name == entry.name), "no detection spec for {}", entry.name);
        }
    }
}
