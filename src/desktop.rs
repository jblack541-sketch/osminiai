use std::ffi::OsStr;
use std::path::{Path, PathBuf};

#[cfg(windows)]
pub const DESKTOP_EXE_NAME: &str = "OSminiAI-Desktop.exe";
#[cfg(not(windows))]
pub const DESKTOP_EXE_NAME: &str = "osminiai-desktop";
pub const DESKTOP_WINDOW_TITLE: &str = "OSminiAI";
pub const DESKTOP_MINI_TITLE: &str = "OSminiAI Mini";
pub const DESKTOP_WINDOW_WIDTH: f64 = 1180.0;
pub const DESKTOP_WINDOW_HEIGHT: f64 = 780.0;

pub const LINUX_DESKTOP_REQUIRED_LIBS: &[&str] = &[
    "libwebkit2gtk-4.1.so.0",
    "libgtk-3.so.0",
];

pub const LINUX_DESKTOP_SIMULATE_MISSING_LIBS_ENV: &str = "OSMINIAI_DESKTOP_SIMULATE_MISSING_LIBS";
pub const WEBKIT_DISABLE_DMABUF_RENDERER_ENV: &str = "WEBKIT_DISABLE_DMABUF_RENDERER";
pub const WEBKIT_DISABLE_COMPOSITING_MODE_ENV: &str = "WEBKIT_DISABLE_COMPOSITING_MODE";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DesktopHandoff {
    /// Spawn the native desktop executable.
    Launch,
    /// Continue normal CLI execution without printing a fallback message.
    Skip,
    /// Desktop binary is present for a bare launch, but desktop runtime prerequisites are missing;
    /// fall back cleanly to the web dashboard and inform the user.
    Fallback(String),
}

pub fn desktop_exe_beside(cli_exe: &Path) -> Option<PathBuf> {
    let dir = cli_exe.parent()?;
    let candidate = dir.join(DESKTOP_EXE_NAME);
    if candidate.is_file() {
        return Some(candidate);
    }
    #[cfg(not(windows))]
    {
        let fallback = dir.join("OSminiAI-Desktop");
        if fallback.is_file() {
            return Some(fallback);
        }
    }
    None
}

/// Resolve the stable executable path to record in desktop shortcuts / autostart entries.
/// For managed installs (`<root>/versions/<ver>/osminiai` with `<root>/current`), prefer
/// `<root>/current/osminiai-desktop` (falling back to `<root>/current/osminiai`) so entries
/// keep working after future self-updates prune older version directories.
pub fn preferred_desktop_launch_exe(cli_exe: &Path) -> PathBuf {
    if let Some(root) = crate::auto_update::detect_managed_root(cli_exe) {
        let current = root.join("current");
        let current_cli = current.join(
            cli_exe
                .file_name()
                .unwrap_or_else(|| OsStr::new(if cfg!(windows) { "osminiai.exe" } else { "osminiai" })),
        );
        if let Some(desktop) = desktop_exe_beside(&current_cli) {
            return desktop;
        }
        if current_cli.is_file() {
            return current_cli;
        }
    }
    desktop_exe_beside(cli_exe).unwrap_or_else(|| cli_exe.to_path_buf())
}

fn env_is_truthy(val: Option<&OsStr>) -> bool {
    val.and_then(|v| v.to_str()).is_some_and(|s| {
        matches!(
            s.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        )
    })
}

pub fn linux_software_rendering_from(
    libgl_software: Option<&OsStr>,
    gallium_driver: Option<&OsStr>,
    mesa_loader: Option<&OsStr>,
    has_dri_render_node: bool,
) -> bool {
    if env_is_truthy(libgl_software) || !has_dri_render_node {
        return true;
    }
    if gallium_driver.and_then(|v| v.to_str()).is_some_and(|v| {
        matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "llvmpipe" | "softpipe" | "swr"
        )
    }) {
        return true;
    }
    mesa_loader.and_then(|v| v.to_str()).is_some_and(|v| {
        matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "swrast" | "llvmpipe"
        )
    })
}

#[cfg(target_os = "linux")]
pub fn linux_has_dri_render_node() -> bool {
    let Ok(entries) = std::fs::read_dir("/dev/dri") else {
        return false;
    };
    entries.flatten().any(|entry| {
        entry
            .file_name()
            .to_str()
            .is_some_and(|name| name.starts_with("renderD"))
            && std::fs::OpenOptions::new()
                .read(true)
                .open(entry.path())
                .is_ok()
    })
}

pub fn linux_webkit_env_plan(
    existing_dmabuf: Option<&OsStr>,
    existing_compositing: Option<&OsStr>,
    libgl_software: Option<&OsStr>,
    gallium_driver: Option<&OsStr>,
    mesa_loader: Option<&OsStr>,
    has_dri_render_node: bool,
) -> Vec<(&'static str, &'static str)> {
    let mut vars = Vec::new();
    if existing_dmabuf.is_none() {
        vars.push((WEBKIT_DISABLE_DMABUF_RENDERER_ENV, "1"));
    }
    if existing_compositing.is_none()
        && linux_software_rendering_from(
            libgl_software,
            gallium_driver,
            mesa_loader,
            has_dri_render_node,
        )
    {
        vars.push((WEBKIT_DISABLE_COMPOSITING_MODE_ENV, "1"));
    }
    vars
}

/// Configure WebKitGTK environment variables before GTK / WebKitGTK initialization so
/// `osminiai-desktop` does not paint blank white/black surfaces under Xvfb, software GL,
/// VMs, containers, or NVIDIA/Wayland DMABUF bugs.
///
/// Only disables WebKit compositing mode under software GL / headless environments (so real
/// hardware-accelerated composited desktops keep GPU compositing and transparency), and
/// always respects explicit user overrides.
#[cfg(target_os = "linux")]
pub fn configure_linux_webkit_env() {
    for (key, value) in linux_webkit_env_plan(
        std::env::var_os(WEBKIT_DISABLE_DMABUF_RENDERER_ENV).as_deref(),
        std::env::var_os(WEBKIT_DISABLE_COMPOSITING_MODE_ENV).as_deref(),
        std::env::var_os("LIBGL_ALWAYS_SOFTWARE").as_deref(),
        std::env::var_os("GALLIUM_DRIVER").as_deref(),
        std::env::var_os("MESA_LOADER_DRIVER_OVERRIDE").as_deref(),
        linux_has_dri_render_node(),
    ) {
        std::env::set_var(key, value);
    }
}

pub fn linux_display_available_from(
    display: Option<&OsStr>,
    wayland_display: Option<&OsStr>,
) -> bool {
    display.is_some_and(|v| !v.is_empty()) || wayland_display.is_some_and(|v| !v.is_empty())
}

pub fn linux_display_available() -> bool {
    linux_display_available_from(
        std::env::var_os("DISPLAY").as_deref(),
        std::env::var_os("WAYLAND_DISPLAY").as_deref(),
    )
}

pub fn ldconfig_library_paths(
    ldconfig_output: &str,
    soname: &str,
    expected_arch: Option<&str>,
) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for raw_line in ldconfig_output.lines() {
        let line = raw_line.trim();
        let Some((lhs, rhs)) = line.split_once(" => ") else {
            continue;
        };
        let Some(entry_name) = lhs.split_whitespace().next() else {
            continue;
        };
        if entry_name != soname {
            continue;
        }
        if let Some(arch) = expected_arch {
            if !lhs.contains(arch) {
                continue;
            }
        }
        let path = rhs.trim();
        if !path.is_empty() {
            paths.push(PathBuf::from(path));
        }
    }
    paths
}

pub fn ldd_missing_libraries(ldd_output: &str) -> Vec<String> {
    let mut missing = Vec::new();
    for raw_line in ldd_output.lines() {
        let line = raw_line.trim();
        let Some((lhs, rhs)) = line.split_once(" => ") else {
            continue;
        };
        if rhs.trim() == "not found" {
            let lib = lhs.trim();
            if !lib.is_empty() && !missing.iter().any(|existing| existing == lib) {
                missing.push(lib.to_string());
            }
        }
    }
    missing
}

pub fn ldd_resolved_library(ldd_output: &str, soname: &str) -> Option<PathBuf> {
    for raw_line in ldd_output.lines() {
        let line = raw_line.trim();
        let Some((lhs, rhs)) = line.split_once(" => ") else {
            continue;
        };
        if lhs.trim() != soname {
            continue;
        }
        let target = rhs.trim();
        if target == "not found" {
            return None;
        }
        let path_str = target.split_whitespace().next()?;
        if !path_str.is_empty() {
            return Some(PathBuf::from(path_str));
        }
    }
    None
}

pub fn find_shared_library_in_dirs(soname: &str, dirs: &[PathBuf]) -> Option<PathBuf> {
    dirs.iter()
        .map(|dir| dir.join(soname))
        .find(|candidate| candidate.is_file())
}

pub fn linux_desktop_unavailable_message(
    has_display: bool,
    missing_libs: &[String],
) -> Option<String> {
    match (has_display, missing_libs.is_empty()) {
        (true, true) => None,
        (false, true) => Some(
            "Desktop window unavailable (no GUI display detected; DISPLAY and WAYLAND_DISPLAY are unset); using the web dashboard instead."
                .to_string(),
        ),
        (true, false) => Some(format!(
            "Desktop window unavailable (missing WebKitGTK/GTK3 runtime libraries: {}); using the web dashboard instead.",
            missing_libs.join(", ")
        )),
        (false, false) => Some(format!(
            "Desktop window unavailable (no GUI display and missing WebKitGTK/GTK3 runtime libraries: {}); using the web dashboard instead.",
            missing_libs.join(", ")
        )),
    }
}

pub fn linux_desktop_launch_failed_message(err: &std::io::Error) -> String {
    format!(
        "Desktop window unavailable (could not start {DESKTOP_EXE_NAME}: {err}); using the web dashboard instead."
    )
}

/// Notice printed on graphical Linux desktops when `osminiai` is launched bare without
/// `osminiai-desktop` beside it (e.g. after an unmanaged single-binary upgrade from v1.9.17).
pub fn linux_missing_desktop_binary_notice(
    args_len: usize,
    desktop_exe: Option<&Path>,
    has_display: bool,
) -> Option<String> {
    if args_len > 1 || desktop_exe.is_some() || !has_display {
        return None;
    }
    Some(format!(
        "Desktop app binary ({DESKTOP_EXE_NAME}) was not found beside osminiai (common after upgrading from v1.9.17). Run `osminiai update --yes` (or `osminiai update --yes --force`) to install it; using the web dashboard for now."
    ))
}

pub fn evaluate_linux_desktop_handoff(
    args_len: usize,
    desktop_exe: Option<&Path>,
    has_display: bool,
    missing_libs: &[String],
) -> DesktopHandoff {
    if args_len > 1 || desktop_exe.is_none() {
        return DesktopHandoff::Skip;
    }
    if let Some(message) = linux_desktop_unavailable_message(has_display, missing_libs) {
        DesktopHandoff::Fallback(message)
    } else {
        DesktopHandoff::Launch
    }
}

#[cfg(target_os = "linux")]
fn linux_ldconfig_arch_tag() -> Option<&'static str> {
    if cfg!(target_arch = "x86_64") {
        Some("x86-64")
    } else if cfg!(target_arch = "aarch64") {
        Some("AArch64")
    } else {
        None
    }
}

#[cfg(target_os = "linux")]
fn linux_default_lib_dirs() -> &'static [&'static str] {
    #[cfg(target_arch = "x86_64")]
    {
        &[
            "/lib/x86_64-linux-gnu",
            "/usr/lib/x86_64-linux-gnu",
            "/lib64",
            "/usr/lib64",
            "/lib",
            "/usr/lib",
            "/usr/local/lib",
        ]
    }
    #[cfg(target_arch = "aarch64")]
    {
        &[
            "/lib/aarch64-linux-gnu",
            "/usr/lib/aarch64-linux-gnu",
            "/lib64",
            "/usr/lib64",
            "/lib",
            "/usr/lib",
            "/usr/local/lib",
        ]
    }
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    {
        &["/lib64", "/usr/lib64", "/lib", "/usr/lib", "/usr/local/lib"]
    }
}

#[cfg(target_os = "linux")]
fn read_ldconfig_output() -> Option<String> {
    for bin in ["ldconfig", "/sbin/ldconfig", "/usr/sbin/ldconfig"] {
        let Ok(output) = std::process::Command::new(bin)
            .arg("-p")
            .env("LC_ALL", "C")
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output()
        else {
            continue;
        };
        if output.status.success() {
            return Some(String::from_utf8_lossy(&output.stdout).into_owned());
        }
    }
    None
}

#[cfg(target_os = "linux")]
fn run_ldd_output(exe: &Path) -> Option<String> {
    let output = std::process::Command::new("ldd")
        .arg(exe)
        .env("LC_ALL", "C")
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    if output.status.success() {
        Some(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        None
    }
}

#[cfg(target_os = "linux")]
pub fn linux_missing_desktop_libs(desktop_exe: Option<&Path>) -> Vec<String> {
    if matches!(
        std::env::var(LINUX_DESKTOP_SIMULATE_MISSING_LIBS_ENV)
            .ok()
            .as_deref(),
        Some("1") | Some("true") | Some("TRUE") | Some("yes") | Some("YES")
    ) {
        return LINUX_DESKTOP_REQUIRED_LIBS
            .iter()
            .map(|lib| (*lib).to_string())
            .collect();
    }

    let mut search_dirs = Vec::new();
    if let Some(ld_path) = std::env::var_os("LD_LIBRARY_PATH") {
        search_dirs.extend(
            std::env::split_paths(&ld_path).filter(|dir| !dir.as_os_str().is_empty()),
        );
    }
    search_dirs.extend(linux_default_lib_dirs().iter().map(PathBuf::from));

    let ldconfig_out = read_ldconfig_output();
    let arch_tag = linux_ldconfig_arch_tag();
    let ldd_out = desktop_exe.and_then(run_ldd_output);

    let mut missing = Vec::new();
    for &lib in LINUX_DESKTOP_REQUIRED_LIBS {
        let in_dirs = find_shared_library_in_dirs(lib, &search_dirs).is_some();
        let in_ldconfig = ldconfig_out.as_deref().is_some_and(|out| {
            ldconfig_library_paths(out, lib, arch_tag)
                .iter()
                .any(|path| path.is_file())
        });
        let in_ldd = ldd_out
            .as_deref()
            .and_then(|out| ldd_resolved_library(out, lib))
            .is_some_and(|path| path.is_file());
        if !in_dirs && !in_ldconfig && !in_ldd {
            missing.push(lib.to_string());
        }
    }

    if let Some(out) = ldd_out.as_deref() {
        for lib in ldd_missing_libraries(out) {
            if !missing.iter().any(|existing| existing == &lib) {
                missing.push(lib);
            }
        }
    }

    missing
}

pub fn desktop_handoff_decision(args_len: usize, desktop_exe: Option<&Path>) -> DesktopHandoff {
    if args_len > 1 || desktop_exe.is_none() {
        return DesktopHandoff::Skip;
    }
    #[cfg(windows)]
    {
        DesktopHandoff::Launch
    }
    #[cfg(target_os = "linux")]
    {
        let has_display = linux_display_available();
        let missing_libs = linux_missing_desktop_libs(desktop_exe);
        evaluate_linux_desktop_handoff(args_len, desktop_exe, has_display, &missing_libs)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        DesktopHandoff::Skip
    }
}

pub fn should_handoff_to_desktop(args_len: usize, desktop_exe: Option<&Path>) -> bool {
    matches!(
        desktop_handoff_decision(args_len, desktop_exe),
        DesktopHandoff::Launch
    )
}

pub fn launch_desktop_detached(desktop_exe: &Path) -> std::io::Result<()> {
    let mut cmd = std::process::Command::new(dunce::simplified(desktop_exe));
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        cmd.creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS);
    }
    #[cfg(target_os = "linux")]
    {
        let mut child = cmd.spawn()?;
        for _ in 0..6 {
            if let Some(status) = child.try_wait()? {
                if status.success() {
                    return Ok(());
                }
                return Err(std::io::Error::other(format!(
                    "exited immediately with status {status}"
                )));
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        Ok(())
    }
    #[cfg(not(target_os = "linux"))]
    {
        cmd.spawn().map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn finds_desktop_exe_beside_cli_binary() {
        let dir = tempdir().unwrap();
        let cli = dir.path().join(if cfg!(windows) {
            "osminiai.exe"
        } else {
            "osminiai"
        });
        fs::write(&cli, b"cli").unwrap();
        assert!(desktop_exe_beside(&cli).is_none());
        let desktop = dir.path().join(DESKTOP_EXE_NAME);
        fs::write(&desktop, b"gui").unwrap();
        assert_eq!(desktop_exe_beside(&cli).as_deref(), Some(desktop.as_path()));
        assert!(!should_handoff_to_desktop(2, Some(desktop.as_path())));
        assert_eq!(
            desktop_handoff_decision(2, Some(desktop.as_path())),
            DesktopHandoff::Skip
        );
        assert_eq!(desktop_handoff_decision(1, None), DesktopHandoff::Skip);
        if cfg!(windows) {
            assert!(should_handoff_to_desktop(1, Some(desktop.as_path())));
        }
        assert_eq!(DESKTOP_WINDOW_TITLE, "OSminiAI");
        assert_eq!(DESKTOP_MINI_TITLE, "OSminiAI Mini");
        assert_eq!(DESKTOP_WINDOW_WIDTH, 1180.0);
        assert_eq!(DESKTOP_WINDOW_HEIGHT, 780.0);
        if cfg!(windows) {
            assert_eq!(DESKTOP_EXE_NAME, "OSminiAI-Desktop.exe");
        } else {
            assert_eq!(DESKTOP_EXE_NAME, "osminiai-desktop");
        }
    }

    #[cfg(not(windows))]
    #[test]
    fn linux_falls_back_to_legacy_desktop_binary_name() {
        let dir = tempdir().unwrap();
        let cli = dir.path().join("osminiai");
        fs::write(&cli, b"cli").unwrap();
        let legacy = dir.path().join("OSminiAI-Desktop");
        fs::write(&legacy, b"gui").unwrap();
        assert_eq!(desktop_exe_beside(&cli).as_deref(), Some(legacy.as_path()));
    }

    #[test]
    fn linux_display_check_recognizes_x11_wayland_and_headless() {
        assert!(!linux_display_available_from(None, None));
        assert!(!linux_display_available_from(
            Some(OsStr::new("")),
            Some(OsStr::new(""))
        ));
        assert!(linux_display_available_from(Some(OsStr::new(":0")), None));
        assert!(linux_display_available_from(
            None,
            Some(OsStr::new("wayland-0"))
        ));
        assert!(linux_display_available_from(
            Some(OsStr::new(":99")),
            Some(OsStr::new("wayland-0"))
        ));
    }

    #[test]
    fn ldconfig_parser_matches_x86_64_and_arm64_entries() {
        let sample = "\
708 libs found in cache `/etc/ld.so.cache'
\tlibwebkit2gtk-4.1.so.0 (libc6,x86-64) => /lib/x86_64-linux-gnu/libwebkit2gtk-4.1.so.0
\tlibgtk-3.so.0 (libc6) => /lib/i386-linux-gnu/libgtk-3.so.0
\tlibgtk-3.so.0 (libc6,x86-64) => /lib/x86_64-linux-gnu/libgtk-3.so.0
\tlibwebkit2gtk-4.1.so.0 (libc6,AArch64) => /lib/aarch64-linux-gnu/libwebkit2gtk-4.1.so.0
\tlibgtk-3.so.0 (libc6,AArch64) => /lib/aarch64-linux-gnu/libgtk-3.so.0
";
        assert_eq!(
            ldconfig_library_paths(sample, "libwebkit2gtk-4.1.so.0", Some("x86-64")),
            vec![PathBuf::from(
                "/lib/x86_64-linux-gnu/libwebkit2gtk-4.1.so.0"
            )]
        );
        assert_eq!(
            ldconfig_library_paths(sample, "libgtk-3.so.0", Some("x86-64")),
            vec![PathBuf::from("/lib/x86_64-linux-gnu/libgtk-3.so.0")]
        );
        assert_eq!(
            ldconfig_library_paths(sample, "libwebkit2gtk-4.1.so.0", Some("AArch64")),
            vec![PathBuf::from(
                "/lib/aarch64-linux-gnu/libwebkit2gtk-4.1.so.0"
            )]
        );
        assert_eq!(
            ldconfig_library_paths(sample, "libgtk-3.so.0", Some("AArch64")),
            vec![PathBuf::from("/lib/aarch64-linux-gnu/libgtk-3.so.0")]
        );
        assert!(ldconfig_library_paths(sample, "libmissing.so.0", Some("x86-64")).is_empty());
    }

    #[test]
    fn ldd_parser_detects_missing_and_resolved_libraries() {
        let sample = "\
\tlinux-vdso.so.1 (0x00007fff12340000)
\tlibwebkit2gtk-4.1.so.0 => not found
\tlibgtk-3.so.0 => /lib/x86_64-linux-gnu/libgtk-3.so.0 (0x00007f0000000000)
\tlibsoup-3.0.so.0 => not found
";
        assert_eq!(
            ldd_missing_libraries(sample),
            vec![
                "libwebkit2gtk-4.1.so.0".to_string(),
                "libsoup-3.0.so.0".to_string(),
            ]
        );
        assert_eq!(
            ldd_resolved_library(sample, "libgtk-3.so.0"),
            Some(PathBuf::from("/lib/x86_64-linux-gnu/libgtk-3.so.0"))
        );
        assert_eq!(
            ldd_resolved_library(sample, "libwebkit2gtk-4.1.so.0"),
            None
        );
    }

    #[test]
    fn shared_library_dir_lookup_finds_present_and_skips_missing() {
        let dir = tempdir().unwrap();
        let lib = dir.path().join("libgtk-3.so.0");
        fs::write(&lib, b"elf").unwrap();
        assert_eq!(
            find_shared_library_in_dirs("libgtk-3.so.0", &[dir.path().to_path_buf()]),
            Some(lib)
        );
        assert_eq!(
            find_shared_library_in_dirs("libwebkit2gtk-4.1.so.0", &[dir.path().to_path_buf()]),
            None
        );
    }

    #[test]
    fn linux_handoff_falls_back_cleanly_when_display_or_libs_missing() {
        let desktop = Path::new("/opt/osminiai/osminiai-desktop");
        let none_missing: Vec<String> = Vec::new();
        let both_missing = vec![
            "libwebkit2gtk-4.1.so.0".to_string(),
            "libgtk-3.so.0".to_string(),
        ];

        assert_eq!(
            evaluate_linux_desktop_handoff(2, Some(desktop), true, &none_missing),
            DesktopHandoff::Skip
        );
        assert_eq!(
            evaluate_linux_desktop_handoff(1, None, true, &none_missing),
            DesktopHandoff::Skip
        );
        assert_eq!(
            evaluate_linux_desktop_handoff(1, Some(desktop), true, &none_missing),
            DesktopHandoff::Launch
        );

        let no_display =
            evaluate_linux_desktop_handoff(1, Some(desktop), false, &none_missing);
        match no_display {
            DesktopHandoff::Fallback(msg) => {
                assert!(msg.contains("Desktop window unavailable"), "{msg}");
                assert!(msg.contains("DISPLAY"), "{msg}");
                assert!(msg.contains("web dashboard"), "{msg}");
            }
            other => panic!("expected Fallback when display missing, got {other:?}"),
        }

        let no_libs =
            evaluate_linux_desktop_handoff(1, Some(desktop), true, &both_missing);
        match no_libs {
            DesktopHandoff::Fallback(msg) => {
                assert!(msg.contains("Desktop window unavailable"), "{msg}");
                assert!(msg.contains("libwebkit2gtk-4.1.so.0"), "{msg}");
                assert!(msg.contains("libgtk-3.so.0"), "{msg}");
                assert!(msg.contains("web dashboard"), "{msg}");
            }
            other => panic!("expected Fallback when libs missing, got {other:?}"),
        }

        let neither =
            evaluate_linux_desktop_handoff(1, Some(desktop), false, &both_missing);
        match neither {
            DesktopHandoff::Fallback(msg) => {
                assert!(msg.contains("Desktop window unavailable"), "{msg}");
                assert!(msg.contains("no GUI display"), "{msg}");
                assert!(msg.contains("libwebkit2gtk-4.1.so.0"), "{msg}");
                assert!(msg.contains("web dashboard"), "{msg}");
            }
            other => panic!("expected Fallback when headless + missing libs, got {other:?}"),
        }

        let spawn_msg = linux_desktop_launch_failed_message(&std::io::Error::other("exec failed"));
        assert!(spawn_msg.contains("Desktop window unavailable"), "{spawn_msg}");
        assert!(spawn_msg.contains("web dashboard"), "{spawn_msg}");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_launch_detached_catches_immediate_failure_and_accepts_clean_exit() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempdir().unwrap();
        let fail_script = dir.path().join("fail-desktop");
        fs::write(&fail_script, b"#!/bin/sh\nexit 127\n").unwrap();
        fs::set_permissions(&fail_script, fs::Permissions::from_mode(0o755)).unwrap();
        let err = launch_desktop_detached(&fail_script).unwrap_err();
        assert!(
            err.to_string().contains("exited immediately"),
            "unexpected error: {err}"
        );

        let ok_script = dir.path().join("ok-desktop");
        fs::write(&ok_script, b"#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&ok_script, fs::Permissions::from_mode(0o755)).unwrap();
        launch_desktop_detached(&ok_script).unwrap();
    }

    #[test]
    fn linux_software_rendering_detection_covers_xvfb_and_mesa_envs() {
        assert!(!linux_software_rendering_from(None, None, None, true));
        assert!(linux_software_rendering_from(None, None, None, false));
        assert!(linux_software_rendering_from(
            Some(OsStr::new("1")),
            None,
            None,
            true
        ));
        assert!(linux_software_rendering_from(
            None,
            Some(OsStr::new("llvmpipe")),
            None,
            true
        ));
        assert!(linux_software_rendering_from(
            None,
            None,
            Some(OsStr::new("swrast")),
            true
        ));
    }

    #[test]
    fn linux_webkit_env_plan_keeps_compositing_enabled_on_hardware_gpu_and_respects_overrides() {
        // Real hardware-accelerated Linux desktop: keep compositing mode enabled!
        let hw = linux_webkit_env_plan(None, None, None, None, None, true);
        assert_eq!(hw, vec![(WEBKIT_DISABLE_DMABUF_RENDERER_ENV, "1")]);

        // Headless / Xvfb / software GL: disable compositing mode as well to avoid blank renders.
        let xvfb = linux_webkit_env_plan(None, None, None, None, None, false);
        assert_eq!(
            xvfb,
            vec![
                (WEBKIT_DISABLE_DMABUF_RENDERER_ENV, "1"),
                (WEBKIT_DISABLE_COMPOSITING_MODE_ENV, "1"),
            ]
        );
        let sw_gl = linux_webkit_env_plan(None, None, Some(OsStr::new("1")), None, None, true);
        assert_eq!(sw_gl, xvfb);

        // Explicit user overrides must never be overwritten.
        let overridden = linux_webkit_env_plan(
            Some(OsStr::new("0")),
            Some(OsStr::new("0")),
            Some(OsStr::new("1")),
            None,
            None,
            false,
        );
        assert!(overridden.is_empty(), "{overridden:?}");
    }

    #[test]
    fn linux_missing_desktop_binary_notice_guides_1_9_17_upgrade_users() {
        let desktop = Path::new("/opt/osminiai/osminiai-desktop");
        assert!(linux_missing_desktop_binary_notice(2, None, true).is_none());
        assert!(linux_missing_desktop_binary_notice(1, Some(desktop), true).is_none());
        assert!(linux_missing_desktop_binary_notice(1, None, false).is_none());

        let msg = linux_missing_desktop_binary_notice(1, None, true)
            .expect("graphical Linux install missing osminiai-desktop should get repair guidance");
        assert!(msg.contains(DESKTOP_EXE_NAME), "{msg}");
        assert!(msg.contains("osminiai update --yes"), "{msg}");
        assert!(msg.contains("--force"), "{msg}");
    }

    #[cfg(unix)]
    #[test]
    fn preferred_desktop_launch_exe_uses_stable_current_symlink_for_managed_installs() {
        let dir = tempdir().unwrap();
        let v1 = dir.path().join("versions/1.9.18");
        fs::create_dir_all(&v1).unwrap();
        fs::write(v1.join(".osminiai-version"), "1.9.18").unwrap();
        fs::write(v1.join("osminiai"), b"cli").unwrap();
        fs::write(v1.join("osminiai-desktop"), b"gui").unwrap();
        let current = dir.path().join("current");
        std::os::unix::fs::symlink(&v1, &current).unwrap();

        assert_eq!(
            preferred_desktop_launch_exe(&v1.join("osminiai")),
            current.join("osminiai-desktop")
        );
    }
}
