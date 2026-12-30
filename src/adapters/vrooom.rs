//! Linux VROOOM opt-in: CPU renderer choice parsing, VROOOM ICD readiness
//! detection, and the pure decision functions the browser adapter and the
//! `osminiai doctor` command share.
//!
//! VROOOM is Google's Vulkan software (CPU) ICD written in Rust. OSminiAI
//! bundles it optionally (Linux x86_64 and ARM64) next to the bundled
//! OSminiBrowser, under `<dir of osminiai executable>/vrooom/`:
//!
//! - `libvulkan_vrooom.so` (the ICD shared library)
//! - `vrooom_icd.json` (ICD manifest with relative `library_path`)
//! - `LICENSE-VROOOM.txt` (Apache-2.0)
//!
//! The default CPU renderer stays SwiftShader; VROOOM is strictly opt-in via
//! `--cpu-renderer vrooom|auto`, the `cpu_renderer` JSON/MCP argument, or
//! `OSMINIAI_CPU_RENDERER`.

use crate::error::{OsMiniError, Result};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub const VROOOM_DIR_NAME: &str = "vrooom";
pub const VROOOM_LIB_NAME: &str = "libvulkan_vrooom.so";
pub const VROOOM_MANIFEST_NAME: &str = "vrooom_icd.json";
pub const VROOOM_ENV_DIR: &str = "OSMINIAI_VROOOM_DIR";
pub const CPU_RENDERER_ENV: &str = "OSMINIAI_CPU_RENDERER";

/// Shared libraries the built ICD links against (from `ldd`), excluding
/// libc/libm/libgcc_s/ld-linux which are always present.
pub const VROOOM_REQUIRED_LIBS: [&str; 3] = [
    "libwayland-client.so.0",
    "libxcb.so.1",
    "libxcb-shm.so.0",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CpuRendererChoice {
    /// No explicit choice anywhere: keep the safe default (SwiftShader).
    #[default]
    Default,
    SwiftShader,
    Vrooom,
    Auto,
}

impl CpuRendererChoice {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::SwiftShader => "swiftshader",
            Self::Vrooom => "vrooom",
            Self::Auto => "auto",
        }
    }

    /// Key used by the browser pool so switching the requested renderer
    /// relaunches the warm browser. Default and SwiftShader render the same
    /// way, so they share one key.
    pub fn pool_key(self) -> &'static str {
        match self {
            Self::Default | Self::SwiftShader => "swiftshader",
            Self::Vrooom => "vrooom",
            Self::Auto => "auto",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolvedCpuRenderer {
    SwiftShader,
    Vrooom,
}

impl ResolvedCpuRenderer {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SwiftShader => "swiftshader",
            Self::Vrooom => "vrooom",
        }
    }
}

/// Parses one `--cpu-renderer` / `cpu_renderer` / `OSMINIAI_CPU_RENDERER`
/// value. Invalid values produce a clear error listing the valid values.
pub fn parse_cpu_renderer(raw: &str) -> Result<CpuRendererChoice> {
    let normalized = raw.trim().to_ascii_lowercase();
    match normalized.as_str() {
        "swiftshader" => Ok(CpuRendererChoice::SwiftShader),
        "vrooom" => Ok(CpuRendererChoice::Vrooom),
        "auto" => Ok(CpuRendererChoice::Auto),
        _ => Err(OsMiniError::Invalid(format!(
            "invalid cpu renderer '{}': valid values are swiftshader, vrooom, auto",
            raw.trim()
        ))),
    }
}

/// Resolves the effective CPU renderer choice.
///
/// Precedence: explicit CLI flag > JSON tool arg (including the legacy
/// `swiftshader: true` boolean) > `OSMINIAI_CPU_RENDERER` env var > default.
/// Any explicit invalid value errors out instead of being silently ignored.
pub fn resolve_cpu_renderer_choice(
    cli: Option<&str>,
    json: Option<&str>,
    swiftshader_bool: bool,
    env: Option<&str>,
) -> Result<CpuRendererChoice> {
    if let Some(raw) = cli {
        return parse_cpu_renderer(raw);
    }
    if let Some(raw) = json {
        return parse_cpu_renderer(raw);
    }
    if swiftshader_bool {
        return Ok(CpuRendererChoice::SwiftShader);
    }
    if let Some(raw) = env {
        return parse_cpu_renderer(raw);
    }
    Ok(CpuRendererChoice::Default)
}

/// Reads `OSMINIAI_CPU_RENDERER`; `None` when unset or blank.
pub fn cpu_renderer_env() -> Option<String> {
    std::env::var(CPU_RENDERER_ENV)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

/// Readiness of the bundled VROOOM ICD on this host.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct VrooomStatus {
    /// Candidate directory (`OSMINIAI_VROOOM_DIR` or `<exe dir>/vrooom`).
    pub dir: Option<PathBuf>,
    /// ICD library + manifest are both present in the directory.
    pub installed: bool,
    /// Installed and every required shared library resolves.
    pub usable: bool,
    /// Absolute path of the ICD manifest, when installed.
    pub icd_path: Option<PathBuf>,
    /// Human-readable reasons VROOOM is not installed/usable.
    pub missing: Vec<String>,
    /// Resolution result for each required shared library.
    pub required_libs: BTreeMap<&'static str, bool>,
}

/// Pure status builder used by both real detection and tests.
pub fn vrooom_status_in(
    dir: &Path,
    required_libs: &BTreeMap<&'static str, bool>,
) -> VrooomStatus {
    vrooom_status_from(
        dir,
        dir.join(VROOOM_LIB_NAME).is_file(),
        dir.join(VROOOM_MANIFEST_NAME).is_file(),
        required_libs,
    )
}

/// Pure status builder with injectable file-existence inputs.
pub fn vrooom_status_from(
    dir: &Path,
    lib_exists: bool,
    manifest_exists: bool,
    required_libs: &BTreeMap<&'static str, bool>,
) -> VrooomStatus {
    let mut missing = Vec::new();
    let dir_label = dir.display().to_string();
    if !lib_exists {
        missing.push(format!("{VROOOM_LIB_NAME} not found in {dir_label}"));
    }
    if !manifest_exists {
        missing.push(format!("{VROOOM_MANIFEST_NAME} not found in {dir_label}"));
    }
    for (lib, resolved) in required_libs {
        if !resolved {
            missing.push(format!("required library {lib} is not resolvable"));
        }
    }
    let installed = lib_exists && manifest_exists;
    let usable = installed && required_libs.values().all(|resolved| *resolved);
    // The manifest stores a relative "./libvulkan_vrooom.so", so hand the
    // Vulkan loader an absolute manifest path instead.
    let icd_path = if installed {
        Some(absolute_dir(dir).join(VROOOM_MANIFEST_NAME))
    } else {
        None
    };
    VrooomStatus {
        dir: Some(dir.to_path_buf()),
        installed,
        usable,
        icd_path,
        missing,
        required_libs: required_libs.clone(),
    }
}

/// Real-world detection of the bundled VROOOM ICD.
pub fn vrooom_status() -> VrooomStatus {
    let dir = vrooom_dir();
    let libs = required_libs_status();
    vrooom_status_in(&dir, &libs)
}

/// Where the bundled VROOOM ICD lives: `OSMINIAI_VROOOM_DIR` when set,
/// otherwise `<dir of the osminiai executable>/vrooom/` (alongside the
/// bundled `osminibrowser/` folder).
pub fn vrooom_dir() -> PathBuf {
    if let Some(explicit) = cpu_renderer_dir_env() {
        return PathBuf::from(explicit);
    }
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join(VROOOM_DIR_NAME)))
        .unwrap_or_else(|| PathBuf::from(VROOOM_DIR_NAME))
}

fn cpu_renderer_dir_env() -> Option<String> {
    std::env::var(VROOOM_ENV_DIR)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn absolute_dir(dir: &Path) -> PathBuf {
    std::path::absolute(dir).unwrap_or_else(|_| dir.to_path_buf())
}

/// Standard shared-library directories checked for the ICD's dependencies.
pub fn standard_lib_dirs() -> Vec<PathBuf> {
    [
        "/lib",
        "/usr/lib",
        "/lib/x86_64-linux-gnu",
        "/usr/lib/x86_64-linux-gnu",
        "/lib/aarch64-linux-gnu",
        "/usr/lib/aarch64-linux-gnu",
        "/usr/lib64",
    ]
    .iter()
    .map(PathBuf::from)
    .collect()
}

/// LD_LIBRARY_PATH entries first, then the standard directories.
pub fn lib_search_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(value) = std::env::var("LD_LIBRARY_PATH") {
        for entry in std::env::split_paths(&value) {
            dirs.push(entry);
        }
    }
    dirs.extend(standard_lib_dirs());
    dirs
}

/// Pure check: does `lib` exist directly inside any of `dirs`?
pub fn lib_resolvable_in(lib: &str, dirs: &[PathBuf]) -> bool {
    dirs.iter().any(|dir| dir.join(lib).is_file())
}

/// Resolves each required library via the usual directories and, when a
/// library is missing there, the ldconfig cache.
pub fn required_libs_status() -> BTreeMap<&'static str, bool> {
    let dirs = lib_search_dirs();
    let mut out = BTreeMap::new();
    for lib in VROOOM_REQUIRED_LIBS {
        let mut resolved = lib_resolvable_in(lib, &dirs);
        if !resolved {
            resolved = ldconfig_cache_resolves(lib);
        }
        out.insert(lib, resolved);
    }
    out
}

fn ldconfig_cache() -> Option<&'static str> {
    static CACHE: OnceLock<Option<String>> = OnceLock::new();
    CACHE
        .get_or_init(|| {
            use std::process::{Command, Stdio};
            let output = Command::new("ldconfig")
                .arg("-p")
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .output()
                .ok()?;
            Some(String::from_utf8_lossy(&output.stdout).into_owned())
        })
        .as_deref()
}

fn ldconfig_cache_resolves(lib: &str) -> bool {
    let Some(cache) = ldconfig_cache() else {
        return false;
    };
    for line in cache.lines() {
        // "libxcb.so.1 (libc6,x86-64) => /usr/lib/x86_64-linux-gnu/libxcb.so.1"
        let Some((soname_part, path_part)) = line.trim().split_once("=>") else {
            continue;
        };
        let soname = soname_part.split_whitespace().next().unwrap_or("");
        if soname != lib {
            continue;
        }
        let path = path_part.trim();
        if !path.is_empty() && Path::new(path).is_file() {
            return true;
        }
    }
    false
}

/// Outcome of resolving a requested CPU renderer.
#[derive(Debug, Clone, PartialEq)]
pub struct CpuRendererDecision {
    pub renderer: ResolvedCpuRenderer,
    /// Short stderr note for the caller to print (never fails a render).
    pub note: Option<String>,
}

/// Pure decision function (injectable inputs, safe for tests):
///
/// - `Default` and `SwiftShader` always resolve to SwiftShader.
/// - Explicit `Vrooom` resolves to VROOOM only on Linux and only when the
///   ICD is usable; otherwise it falls back to SwiftShader with a note.
/// - `Auto` picks VROOOM only on Linux with no hardware GPU and a usable ICD;
///   otherwise SwiftShader (silently on Linux, with a note elsewhere).
pub fn resolve_cpu_renderer(
    choice: CpuRendererChoice,
    linux: bool,
    hardware_gpu: bool,
    vrooom: &VrooomStatus,
) -> CpuRendererDecision {
    let os = std::env::consts::OS;
    match choice {
        CpuRendererChoice::Default | CpuRendererChoice::SwiftShader => CpuRendererDecision {
            renderer: ResolvedCpuRenderer::SwiftShader,
            note: None,
        },
        CpuRendererChoice::Vrooom => {
            if !linux {
                return CpuRendererDecision {
                    renderer: ResolvedCpuRenderer::SwiftShader,
                    note: Some(format!(
                        "osminiai: --cpu-renderer vrooom is Linux-only; ignoring it on {os} and using SwiftShader"
                    )),
                };
            }
            if !vrooom.usable {
                return CpuRendererDecision {
                    renderer: ResolvedCpuRenderer::SwiftShader,
                    note: Some(format!(
                        "osminiai: VROOOM is not usable ({}); falling back to SwiftShader",
                        if vrooom.missing.is_empty() {
                            "prerequisites missing".to_string()
                        } else {
                            vrooom.missing.join("; ")
                        }
                    )),
                };
            }
            CpuRendererDecision {
                renderer: ResolvedCpuRenderer::Vrooom,
                note: None,
            }
        }
        CpuRendererChoice::Auto => {
            if !linux {
                return CpuRendererDecision {
                    renderer: ResolvedCpuRenderer::SwiftShader,
                    note: Some(format!(
                        "osminiai: --cpu-renderer auto is Linux-only; ignoring it on {os} and using SwiftShader"
                    )),
                };
            }
            if hardware_gpu || !vrooom.usable {
                return CpuRendererDecision {
                    renderer: ResolvedCpuRenderer::SwiftShader,
                    note: None,
                };
            }
            CpuRendererDecision {
                renderer: ResolvedCpuRenderer::Vrooom,
                note: None,
            }
        }
    }
}

/// Pure form of [`browser_vk_icd_manifest`]: the absolute ICD manifest path to
/// export as `VK_ICD_FILENAMES`/`VK_DRIVER_FILES` when the resolved renderer
/// is VROOOM, or `None` otherwise (hardware GPU, SwiftShader, non-Linux).
pub fn vk_icd_manifest_from(
    gpu: bool,
    decision: &CpuRendererDecision,
    vrooom: &VrooomStatus,
) -> Option<PathBuf> {
    if gpu {
        return None;
    }
    match decision.renderer {
        ResolvedCpuRenderer::Vrooom => vrooom.icd_path.clone(),
        ResolvedCpuRenderer::SwiftShader => None,
    }
}

/// The `VK_ICD_FILENAMES`/`VK_DRIVER_FILES` value for a browser spawn.
/// Browser children run with `env_clear()`, so the VROOOM ICD must be set
/// explicitly — and it must not leak for SwiftShader launches.
/// Any decision note is printed to stderr here, once per spawn.
pub fn browser_vk_icd_manifest(
    launch: &crate::adapters::browser::BrowserLaunchOpts,
) -> Option<PathBuf> {
    let status = vrooom_status();
    let decision = resolve_cpu_renderer(
        launch.cpu_renderer,
        cfg!(target_os = "linux"),
        crate::adapters::site_profiles::detect_hardware_gpu(),
        &status,
    );
    if !launch.gpu {
        if let Some(note) = &decision.note {
            eprintln!("{note}");
        }
    }
    vk_icd_manifest_from(launch.gpu, &decision, &status)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all_libs_ok() -> BTreeMap<&'static str, bool> {
        VROOOM_REQUIRED_LIBS.iter().map(|lib| (*lib, true)).collect()
    }

    fn no_libs_ok() -> BTreeMap<&'static str, bool> {
        VROOOM_REQUIRED_LIBS.iter().map(|lib| (*lib, false)).collect()
    }

    #[test]
    fn parse_cpu_renderer_accepts_valid_values_case_insensitively() {
        assert_eq!(
            parse_cpu_renderer("swiftshader").unwrap(),
            CpuRendererChoice::SwiftShader
        );
        assert_eq!(parse_cpu_renderer(" VROOOM ").unwrap(), CpuRendererChoice::Vrooom);
        assert_eq!(parse_cpu_renderer("Auto").unwrap(), CpuRendererChoice::Auto);
        assert_eq!(
            parse_cpu_renderer("auto").unwrap(),
            CpuRendererChoice::Auto
        );
    }

    #[test]
    fn parse_cpu_renderer_rejects_invalid_values_with_clear_error() {
        for raw in ["bogus", "", " swift", "d3d11"] {
            let err = parse_cpu_renderer(raw).unwrap_err();
            let text = err.to_string();
            assert!(text.contains(raw.trim()), "error should echo '{raw}': {text}");
            assert!(text.contains("swiftshader"), "{text}");
            assert!(text.contains("vrooom"), "{text}");
            assert!(text.contains("auto"), "{text}");
        }
    }

    #[test]
    fn choice_precedence_is_cli_over_json_over_bool_over_env() {
        use CpuRendererChoice::{Auto, Default, SwiftShader, Vrooom};
        // No input anywhere -> default.
        assert_eq!(
            resolve_cpu_renderer_choice(None, None, false, None).unwrap(),
            Default
        );
        // Env only.
        assert_eq!(
            resolve_cpu_renderer_choice(None, None, false, Some("vrooom")).unwrap(),
            Vrooom
        );
        // Legacy swiftshader boolean beats env.
        assert_eq!(
            resolve_cpu_renderer_choice(None, None, true, Some("vrooom")).unwrap(),
            SwiftShader
        );
        // JSON arg beats boolean and env.
        assert_eq!(
            resolve_cpu_renderer_choice(None, Some("auto"), true, Some("vrooom")).unwrap(),
            Auto
        );
        // Explicit CLI flag beats everything.
        assert_eq!(
            resolve_cpu_renderer_choice(Some("vrooom"), Some("auto"), true, Some("auto"))
                .unwrap(),
            Vrooom
        );
        // Invalid values fail at each precedence level.
        assert!(resolve_cpu_renderer_choice(Some("nope"), None, false, None).is_err());
        assert!(resolve_cpu_renderer_choice(None, Some("nope"), false, None).is_err());
        assert!(resolve_cpu_renderer_choice(None, None, false, Some("nope")).is_err());
    }

    #[test]
    fn pool_key_collapses_default_and_swiftshader() {
        assert_eq!(
            CpuRendererChoice::Default.pool_key(),
            CpuRendererChoice::SwiftShader.pool_key()
        );
        assert_ne!(CpuRendererChoice::Default.pool_key(), CpuRendererChoice::Vrooom.pool_key());
        assert_ne!(CpuRendererChoice::Auto.pool_key(), CpuRendererChoice::Vrooom.pool_key());
    }

    #[test]
    fn vrooom_status_reports_installed_usable_and_missing() {
        let dir = tempfile::tempdir().unwrap();
        let empty = vrooom_status_in(dir.path(), &all_libs_ok());
        assert!(!empty.installed);
        assert!(!empty.usable);
        assert!(empty.icd_path.is_none());
        assert!(empty
            .missing
            .iter()
            .any(|reason| reason.contains(VROOOM_LIB_NAME)));
        assert!(empty
            .missing
            .iter()
            .any(|reason| reason.contains(VROOOM_MANIFEST_NAME)));

        std::fs::write(dir.path().join(VROOOM_LIB_NAME), b"icd").unwrap();
        std::fs::write(dir.path().join(VROOOM_MANIFEST_NAME), b"{}").unwrap();

        let installed_no_libs = vrooom_status_in(dir.path(), &no_libs_ok());
        assert!(installed_no_libs.installed);
        assert!(!installed_no_libs.usable);
        assert!(installed_no_libs
            .missing
            .iter()
            .any(|reason| reason.contains("libwayland-client.so.0")));
        assert!(installed_no_libs.icd_path.is_some());

        let ready = vrooom_status_in(dir.path(), &all_libs_ok());
        assert!(ready.installed);
        assert!(ready.usable);
        assert!(ready.missing.is_empty());
        let icd = ready.icd_path.unwrap();
        assert!(icd.is_absolute());
        assert_eq!(icd.file_name().unwrap(), VROOOM_MANIFEST_NAME);
        assert_eq!(icd.parent().unwrap(), std::path::absolute(dir.path()).unwrap());
    }

    #[test]
    fn lib_resolvable_in_checks_each_directory() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("libxcb.so.1"), b"lib").unwrap();
        assert!(lib_resolvable_in("libxcb.so.1", &[dir.path().to_path_buf()]));
        assert!(!lib_resolvable_in("libwayland-client.so.0", &[dir.path().to_path_buf()]));
        assert!(!lib_resolvable_in("libxcb.so.1", &[]));
        let dirs = lib_search_dirs();
        for expected in standard_lib_dirs() {
            assert!(dirs.contains(&expected));
        }
    }

    #[test]
    fn resolve_decisions_cover_all_fallback_paths() {
        let usable = vrooom_status_from(Path::new("/opt/vrooom"), true, true, &all_libs_ok());
        let broken = vrooom_status_from(Path::new("/opt/vrooom"), true, false, &no_libs_ok());

        // Default and explicit swiftshader never leave SwiftShader.
        for choice in [CpuRendererChoice::Default, CpuRendererChoice::SwiftShader] {
            let decision = resolve_cpu_renderer(choice, false, true, &broken);
            assert_eq!(decision.renderer, ResolvedCpuRenderer::SwiftShader);
            assert!(decision.note.is_none());
            let decision = resolve_cpu_renderer(choice, true, false, &usable);
            assert_eq!(decision.renderer, ResolvedCpuRenderer::SwiftShader);
            assert!(decision.note.is_none());
        }

        // Explicit vrooom: usable on Linux wins, even with a hardware GPU present.
        let decision = resolve_cpu_renderer(CpuRendererChoice::Vrooom, true, true, &usable);
        assert_eq!(decision.renderer, ResolvedCpuRenderer::Vrooom);
        assert!(decision.note.is_none());

        // Explicit vrooom on Linux without prerequisites: warn and fall back.
        let decision = resolve_cpu_renderer(CpuRendererChoice::Vrooom, true, false, &broken);
        assert_eq!(decision.renderer, ResolvedCpuRenderer::SwiftShader);
        let note = decision.note.unwrap();
        assert!(note.contains("falling back to SwiftShader"), "{note}");
        assert!(note.contains(VROOOM_MANIFEST_NAME), "{note}");

        // Explicit vrooom on non-Linux: ignored with a note.
        let decision = resolve_cpu_renderer(CpuRendererChoice::Vrooom, false, false, &usable);
        assert_eq!(decision.renderer, ResolvedCpuRenderer::SwiftShader);
        assert!(decision.note.unwrap().contains("Linux-only"));

        // Auto: vrooom only on CPU-only Linux with a usable ICD.
        let decision = resolve_cpu_renderer(CpuRendererChoice::Auto, true, false, &usable);
        assert_eq!(decision.renderer, ResolvedCpuRenderer::Vrooom);
        assert!(decision.note.is_none());
        let decision = resolve_cpu_renderer(CpuRendererChoice::Auto, true, true, &usable);
        assert_eq!(decision.renderer, ResolvedCpuRenderer::SwiftShader);
        assert!(decision.note.is_none());
        let decision = resolve_cpu_renderer(CpuRendererChoice::Auto, true, false, &broken);
        assert_eq!(decision.renderer, ResolvedCpuRenderer::SwiftShader);
        assert!(decision.note.is_none());
        let decision = resolve_cpu_renderer(CpuRendererChoice::Auto, false, false, &usable);
        assert_eq!(decision.renderer, ResolvedCpuRenderer::SwiftShader);
        assert!(decision.note.unwrap().contains("Linux-only"));
    }

    #[test]
    fn vk_icd_manifest_follows_decision_and_gpu() {
        let usable = vrooom_status_from(Path::new("/opt/vrooom"), true, true, &all_libs_ok());
        let vrooom_decision = CpuRendererDecision {
            renderer: ResolvedCpuRenderer::Vrooom,
            note: None,
        };
        let swiftshader_decision = CpuRendererDecision {
            renderer: ResolvedCpuRenderer::SwiftShader,
            note: None,
        };
        // Hardware GPU always wins: no VK env even for a VROOOM decision.
        assert_eq!(vk_icd_manifest_from(true, &vrooom_decision, &usable), None);
        assert_eq!(
            vk_icd_manifest_from(false, &vrooom_decision, &usable),
            Some(absolute_dir(Path::new("/opt/vrooom")).join(VROOOM_MANIFEST_NAME))
        );
        assert_eq!(vk_icd_manifest_from(false, &swiftshader_decision, &usable), None);
    }

    #[test]
    fn standard_lib_dirs_include_x86_64_and_arm64() {
        let dirs = standard_lib_dirs();
        assert!(dirs.contains(&PathBuf::from("/lib/x86_64-linux-gnu")));
        assert!(dirs.contains(&PathBuf::from("/usr/lib/x86_64-linux-gnu")));
        assert!(dirs.contains(&PathBuf::from("/lib/aarch64-linux-gnu")));
        assert!(dirs.contains(&PathBuf::from("/usr/lib/aarch64-linux-gnu")));
    }
}
