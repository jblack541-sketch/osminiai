//! Hardware-aware local model recommendations, local-vs-cloud job routing,
//! approval-gated background installation for Ollama and ComfyUI models, and
//! stock ComfyUI workflow generation with Ollama VRAM unloading.
//!
//! Every model in the verified catalog is permissively licensed (Apache-2.0 or
//! MIT) and safe for commercial use. Private jobs never leave this PC, and paid
//! cloud services always require explicit approval.

use crate::dashboard::{localhost_request, DashboardState};
use crate::local_ai::LocalAiConfig;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use parking_lot::Mutex;
use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

const DEFAULT_OLLAMA_URL: &str = "http://127.0.0.1:11434";
const DEFAULT_COMFYUI_URL: &str = "http://127.0.0.1:8188";
const PREFS_FILE_NAME: &str = "local-models.json";
const MEDIA_JOBS_FILE_NAME: &str = "media-jobs.json";
const MAX_PERSISTED_MEDIA_JOBS: usize = 100;
const KV_CACHE_HONEST_NOTE: &str = "Q8 KV cache (OLLAMA_KV_CACHE_TYPE=q8_0) is an Ollama server environment setting applied automatically when OSminiAI starts Ollama; it cannot be forced onto an already-running external Ollama instance.";

// ---------------------------------------------------------------------------
// Hardware detection
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VramTier {
    CpuOnly,
    Low4Gb,
    Mid6Gb,
    Mainstream8Gb,
    High12To16Gb,
    Enthusiast24Gb,
    Workstation32GbPlus,
}

impl VramTier {
    pub fn from_vram_mb(vram_mb: u64) -> Self {
        match vram_mb {
            0..=3499 => Self::CpuOnly,
            3500..=5499 => Self::Low4Gb,
            5500..=7399 => Self::Mid6Gb,
            7400..=11499 => Self::Mainstream8Gb,
            11500..=19999 => Self::High12To16Gb,
            20000..=29999 => Self::Enthusiast24Gb,
            _ => Self::Workstation32GbPlus,
        }
    }

    pub fn label(self, has_gpu_name: bool) -> String {
        match self {
            Self::CpuOnly => {
                if has_gpu_name {
                    "CPU only (graphics card has under 4 GB memory)".to_string()
                } else {
                    "CPU only (no graphics card found)".to_string()
                }
            }
            Self::Low4Gb => "4 GB graphics card".to_string(),
            Self::Mid6Gb => "6 GB graphics card".to_string(),
            Self::Mainstream8Gb => "8 GB graphics card".to_string(),
            Self::High12To16Gb => "12-16 GB graphics card".to_string(),
            Self::Enthusiast24Gb => "24 GB graphics card".to_string(),
            Self::Workstation32GbPlus => "32 GB+ graphics card".to_string(),
        }
    }

    /// Recommended Ollama context window for this hardware tier (always >= 16384).
    pub fn recommended_coding_ctx(self) -> u32 {
        match self {
            Self::CpuOnly | Self::Low4Gb | Self::Mid6Gb => 16384,
            Self::Mainstream8Gb | Self::High12To16Gb => 32768,
            Self::Enthusiast24Gb | Self::Workstation32GbPlus => 65536,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HardwareProfile {
    pub gpu_name: Option<String>,
    pub gpu_vendor: String,
    pub vram_mb: u64,
    pub ram_mb: u64,
    pub free_disk_mb: u64,
    pub tier: VramTier,
    pub tier_label: String,
    pub honesty_notes: Vec<String>,
}

fn is_generic_gpu_name(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    lower.is_empty()
        || lower == "graphics adapter"
        || lower == "vga"
        || lower.contains("vga compatible")
        || lower.contains("microsoft basic display")
        || lower.contains("microsoft basic render")
        || lower.contains("microsoft remote display")
        || lower.contains("llvmpipe")
        || lower.contains("virtio")
        || lower.contains("bochs")
        || lower.contains("qxl")
        || lower.contains("vmware svga")
}

impl HardwareProfile {
    /// Build a deterministic hardware profile from explicit specs.
    /// Useful for unit tests and API simulation/overrides.
    pub fn from_specs(
        gpu_name: Option<String>,
        gpu_vendor: impl Into<String>,
        vram_mb: u64,
        ram_mb: u64,
        free_disk_mb: u64,
    ) -> Self {
        let tier = VramTier::from_vram_mb(vram_mb);
        let cleaned_name = gpu_name.and_then(|s| {
            let trimmed = s.trim().to_string();
            if trimmed.is_empty() || (tier == VramTier::CpuOnly && is_generic_gpu_name(&trimmed)) {
                None
            } else {
                Some(trimmed)
            }
        });
        let vendor = if cleaned_name.is_none() && tier == VramTier::CpuOnly {
            "none".to_string()
        } else {
            normalize_vendor(&gpu_vendor.into(), cleaned_name.as_deref())
        };
        let tier_label = tier.label(cleaned_name.is_some());

        let mut honesty_notes = Vec::new();
        if tier == VramTier::CpuOnly {
            honesty_notes.push(
                "No graphics card with at least 4 GB of memory was found. Local coding runs slowly on your processor, and local images or video are not supported on this PC.".to_string(),
            );
        } else if tier == VramTier::Low4Gb {
            honesty_notes.push(
                "Local images need at least 6 GB of graphics memory and local video needs at least 8 GB. Local coding still runs on this PC.".to_string(),
            );
        } else if tier == VramTier::Mid6Gb {
            honesty_notes.push(
                "Local video needs at least 8 GB of graphics memory. Local coding and Z-Image-Turbo images can run on this PC.".to_string(),
            );
        }

        if matches!(vendor.as_str(), "amd" | "intel" | "apple") {
            honesty_notes.push(
                "Only NVIDIA 8 GB graphics cards have been tested directly so far. Recommendations for AMD, Intel, and Apple graphics are best-effort.".to_string(),
            );
        }

        if free_disk_mb == 0 {
            honesty_notes.push(
                "Free disk space could not be measured automatically. Check that you have enough room before downloading large AI models.".to_string(),
            );
        } else if free_disk_mb < 15 * 1024 {
            honesty_notes.push(format!(
                "Low free disk space ({:.1} GB free). Local AI models range from 2.7 GB to 28.9 GB; keep at least 15 GB free.",
                free_disk_mb as f64 / 1024.0
            ));
        }

        Self {
            gpu_name: cleaned_name,
            gpu_vendor: vendor,
            vram_mb,
            ram_mb,
            free_disk_mb,
            tier,
            tier_label,
            honesty_notes,
        }
    }
}

fn normalize_vendor(raw_vendor: &str, gpu_name: Option<&str>) -> String {
    let lower = raw_vendor.trim().to_ascii_lowercase();
    match lower.as_str() {
        "nvidia" | "amd" | "intel" | "apple" | "none" | "unknown" => return lower,
        _ => {}
    }
    if let Some(name) = gpu_name {
        return infer_vendor_from_name(name);
    }
    if lower.is_empty() {
        "none".to_string()
    } else {
        "unknown".to_string()
    }
}

fn infer_vendor_from_name(name: &str) -> String {
    let lower = name.to_ascii_lowercase();
    if lower.contains("nvidia")
        || lower.contains("geforce")
        || lower.contains("rtx")
        || lower.contains("gtx")
        || lower.contains("quadro")
        || lower.contains("tesla")
    {
        "nvidia".to_string()
    } else if lower.contains("amd") || lower.contains("radeon") || lower.contains("rx ") {
        "amd".to_string()
    } else if lower.contains("intel")
        || lower.contains("arc ")
        || lower.contains("iris")
        || lower.contains("uhd")
    {
        "intel".to_string()
    } else if lower.contains("apple") {
        "apple".to_string()
    } else {
        "unknown".to_string()
    }
}

/// Resolve the directory where Ollama stores models (`OLLAMA_MODELS` env var or
/// `~/.ollama/models` / `%USERPROFILE%\.ollama\models`).
pub(crate) fn ollama_models_dir() -> Option<PathBuf> {
    if let Some(val) = std::env::var_os("OLLAMA_MODELS") {
        if !val.is_empty() {
            return Some(PathBuf::from(val));
        }
    }
    #[cfg(unix)]
    {
        std::env::var_os("HOME")
            .filter(|h| !h.is_empty())
            .map(|h| PathBuf::from(h).join(".ollama").join("models"))
    }
    #[cfg(windows)]
    {
        std::env::var_os("USERPROFILE")
            .filter(|h| !h.is_empty())
            .map(|h| PathBuf::from(h).join(".ollama").join("models"))
    }
    #[cfg(not(any(unix, windows)))]
    {
        None
    }
}

/// Detect free disk space on the drive where Ollama actually stores models,
/// walking up to the nearest existing ancestor directory and falling back to
/// OSminiAI's `home` only if that fails.
pub(crate) fn detect_ollama_free_disk_mb(home: &Path) -> u64 {
    if let Some(models_dir) = ollama_models_dir() {
        let mb = detect_free_disk_mb(&models_dir);
        if mb > 0 {
            return mb;
        }
    }
    detect_free_disk_mb(home)
}

/// Detect this PC's GPU, RAM, and free disk space safely without panicking.
pub fn detect_hardware(home: &Path) -> HardwareProfile {
    detect_hardware_with(detect_gpu, detect_ram_mb, || {
        detect_ollama_free_disk_mb(home)
    })
}

/// Injectable hardware detection helper for deterministic tests.
pub fn detect_hardware_with<FGpu, FRam, FDisk>(
    gpu_probe: FGpu,
    ram_probe: FRam,
    disk_probe: FDisk,
) -> HardwareProfile
where
    FGpu: FnOnce() -> (Option<String>, String, u64),
    FRam: FnOnce() -> u64,
    FDisk: FnOnce() -> u64,
{
    let (gpu_name, gpu_vendor, vram_mb) = gpu_probe();
    let ram_mb = ram_probe();
    let free_disk_mb = disk_probe();
    HardwareProfile::from_specs(gpu_name, gpu_vendor, vram_mb, ram_mb, free_disk_mb)
}

fn run_cmd_stdout(bin: &str, args: &[&str]) -> Option<String> {
    let mut cmd = Command::new(bin);
    cmd.args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let out = cmd.output().ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).to_string())
}

fn parse_nvidia_smi_line(output: &str) -> Option<(String, u64)> {
    for raw in output.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        let (name_part, mem_part) = line.rsplit_once(',')?;
        let name = name_part.trim();
        let vram_mb = mem_part.trim().parse::<f64>().ok()?;
        if !name.is_empty() && vram_mb.is_finite() && vram_mb >= 0.0 {
            return Some((name.to_string(), vram_mb.round() as u64));
        }
    }
    None
}

fn detect_gpu() -> (Option<String>, String, u64) {
    if std::env::var_os("OSMINIAI_NO_GPU").is_some() {
        return (None, "none".to_string(), 0);
    }

    if let Some(stdout) = run_cmd_stdout(
        "nvidia-smi",
        &[
            "--query-gpu=name,memory.total",
            "--format=csv,noheader,nounits",
        ],
    ) {
        if let Some((name, vram_mb)) = parse_nvidia_smi_line(&stdout) {
            return (Some(name), "nvidia".to_string(), vram_mb);
        }
    }

    #[cfg(target_os = "linux")]
    {
        if let Some(found) = detect_linux_drm_gpu() {
            return found;
        }
    }

    #[cfg(windows)]
    {
        if let Some(found) = detect_windows_gpu() {
            return found;
        }
    }

    #[cfg(target_os = "macos")]
    {
        if std::env::consts::ARCH == "aarch64" {
            let ram = detect_ram_mb();
            // Apple Silicon shares unified memory; ~75% is typically usable for GPU workloads.
            let unified_vram = (ram * 3) / 4;
            return (
                Some("Apple Silicon GPU".to_string()),
                "apple".to_string(),
                unified_vram,
            );
        }
    }

    (None, "none".to_string(), 0)
}

#[cfg(target_os = "linux")]
fn detect_linux_drm_gpu() -> Option<(Option<String>, String, u64)> {
    let entries = fs::read_dir("/sys/class/drm").ok()?;
    let mut best: Option<(Option<String>, String, u64)> = None;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if !name_str.starts_with("card") || name_str.contains('-') {
            continue;
        }
        let dev_dir = entry.path().join("device");
        let vendor_hex = match fs::read_to_string(dev_dir.join("vendor")) {
            Ok(v) => v.trim().to_ascii_lowercase(),
            Err(_) => continue,
        };
        let vendor = match vendor_hex.as_str() {
            "0x10de" => "nvidia",
            "0x1002" => "amd",
            "0x8086" => "intel",
            _ => "unknown",
        };
        let vram_bytes = fs::read_to_string(dev_dir.join("mem_info_vram_total"))
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or(0);
        let vram_mb = vram_bytes / (1024 * 1024);
        let gpu_label = match vendor {
            "amd" => Some("AMD Graphics".to_string()),
            "intel" => Some("Intel Graphics".to_string()),
            "nvidia" => Some("NVIDIA Graphics".to_string()),
            _ => None,
        };
        let replace = match &best {
            None => true,
            Some((_, _, prev_vram)) => vram_mb > *prev_vram,
        };
        if replace {
            best = Some((gpu_label, vendor.to_string(), vram_mb));
        }
    }
    best
}

#[cfg(windows)]
fn detect_windows_gpu() -> Option<(Option<String>, String, u64)> {
    const SCRIPT: &str = r#"
$ErrorActionPreference = 'SilentlyContinue'
Get-CimInstance Win32_VideoController | ForEach-Object {
    "$($_.Name)|$($_.AdapterRAM)"
}
Get-ItemProperty 'HKLM:\SYSTEM\ControlSet001\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}\*' | ForEach-Object {
    $n = $_.DriverDesc
    if (-not $n) { $n = $_.'HardwareInformation.AdapterString' }
    $m = $_.'HardwareInformation.qwMemorySize'
    if ($m -is [byte[]]) { $m = [BitConverter]::ToUInt64($m, 0) }
    if ($n -or $m) { "$n|$m" }
}
"#;
    let stdout = run_cmd_stdout(
        "powershell.exe",
        &["-NoLogo", "-NoProfile", "-NonInteractive", "-Command", SCRIPT],
    )?;
    let mut best_name: Option<String> = None;
    let mut best_bytes: u64 = 0;
    for raw in stdout.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        let (name_raw, mem_raw) = line.split_once('|').unwrap_or((line, ""));
        let name = name_raw.trim();
        if is_generic_gpu_name(name) {
            continue;
        }
        let bytes = mem_raw.trim().parse::<u64>().unwrap_or(0);
        if best_name.is_none() || bytes > best_bytes {
            best_name = Some(name.to_string());
            best_bytes = bytes;
        }
    }
    let name = best_name?;
    let vendor = infer_vendor_from_name(&name);
    let vram_mb = best_bytes / (1024 * 1024);
    Some((Some(name), vendor, vram_mb))
}

fn detect_ram_mb() -> u64 {
    #[cfg(target_os = "linux")]
    {
        if let Ok(text) = fs::read_to_string("/proc/meminfo") {
            if let Some(kb) = text
                .lines()
                .find(|l| l.starts_with("MemTotal:"))
                .and_then(|l| l.split_whitespace().nth(1))
                .and_then(|n| n.parse::<u64>().ok())
            {
                return kb / 1024;
            }
        }
        0
    }
    #[cfg(target_os = "macos")]
    {
        if let Some(out) = run_cmd_stdout("sysctl", &["-n", "hw.memsize"]) {
            if let Ok(bytes) = out.trim().parse::<u64>() {
                return bytes / (1024 * 1024);
            }
        }
        0
    }
    #[cfg(windows)]
    {
        if let Some(out) = run_cmd_stdout(
            "powershell.exe",
            &[
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "(Get-CimInstance Win32_ComputerSystem).TotalPhysicalMemory",
            ],
        ) {
            if let Ok(bytes) = out.trim().parse::<u64>() {
                return bytes / (1024 * 1024);
            }
        }
        0
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        0
    }
}

fn detect_free_disk_mb(path: &Path) -> u64 {
    let target = path
        .ancestors()
        .find(|p| p.exists())
        .unwrap_or_else(|| Path::new("."));

    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        if let Ok(c_path) = std::ffi::CString::new(target.as_os_str().as_bytes()) {
            let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
            if unsafe { libc::statvfs(c_path.as_ptr(), &mut stat) } == 0 {
                let bytes = (stat.f_bavail as u64).saturating_mul(stat.f_frsize as u64);
                return bytes / (1024 * 1024);
            }
        }
        0
    }

    #[cfg(windows)]
    {
        let resolved = fs::canonicalize(target).unwrap_or_else(|_| target.to_path_buf());
        let raw = resolved.to_string_lossy();
        let trimmed = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
        let drive = trimmed
            .chars()
            .next()
            .filter(|c| c.is_ascii_alphabetic())
            .unwrap_or('C');
        if let Some(out) = run_cmd_stdout(
            "powershell.exe",
            &[
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                &format!("(Get-PSDrive -Name {drive}).Free"),
            ],
        ) {
            if let Ok(bytes) = out.trim().parse::<u64>() {
                return bytes / (1024 * 1024);
            }
        }
        0
    }

    #[cfg(not(any(unix, windows)))]
    {
        let _ = target;
        0
    }
}

// ---------------------------------------------------------------------------
// Verified model catalog
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelCategory {
    Coding,
    Image,
    Video,
}

impl ModelCategory {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Coding => "coding",
            Self::Image => "image",
            Self::Video => "video",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelRuntime {
    Ollama,
    Comfyui,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelFile {
    pub name: String,
    pub repo: String,
    pub path: String,
    pub size_bytes: u64,
    pub sha256: String,
    pub license: String,
    pub license_url: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CatalogModel {
    pub id: String,
    pub name: String,
    pub category: ModelCategory,
    pub runtime: ModelRuntime,
    pub install_ref: String,
    pub download_gb: f64,
    pub min_vram_gb: f64,
    pub min_ram_gb: f64,
    pub recommended_ctx: Option<u32>,
    pub kv_cache_quant: Option<String>,
    pub keep_alive: Option<String>,
    pub license: String,
    pub license_url: String,
    pub commercial_ok: bool,
    pub tool_calling: bool,
    pub min_tier: VramTier,
    pub tested: bool,
    #[serde(default)]
    pub test_only: bool,
    pub note: Option<String>,
    #[serde(default)]
    pub equivalent_tags: Vec<String>,
    #[serde(default)]
    pub files: Vec<ModelFile>,
}

fn wan_umt5_file() -> ModelFile {
    ModelFile {
        name: "umt5_xxl_fp8_e4m3fn_scaled.safetensors".to_string(),
        repo: "Comfy-Org/Wan_2.1_ComfyUI_repackaged".to_string(),
        path: "split_files/text_encoders/umt5_xxl_fp8_e4m3fn_scaled.safetensors".to_string(),
        size_bytes: 6_735_906_897,
        sha256: "c3355d30191f1f066b26d93fba017ae9809dce6c627dda5f6a66eaa651204f68".to_string(),
        license: "Apache-2.0".to_string(),
        license_url: "https://huggingface.co/Comfy-Org/Wan_2.1_ComfyUI_repackaged".to_string(),
    }
}

fn wan_vae_file() -> ModelFile {
    ModelFile {
        name: "wan_2.1_vae.safetensors".to_string(),
        repo: "Comfy-Org/Wan_2.1_ComfyUI_repackaged".to_string(),
        path: "split_files/vae/wan_2.1_vae.safetensors".to_string(),
        size_bytes: 253_815_318,
        sha256: "2fc39d31359a4b0a64f55876d8ff7fa8d780956ae2cb13463b0223e15148976b".to_string(),
        license: "Apache-2.0".to_string(),
        license_url: "https://huggingface.co/Comfy-Org/Wan_2.1_ComfyUI_repackaged".to_string(),
    }
}

/// Verified catalog of commercially usable, permissively licensed local models.
pub fn catalog() -> Vec<CatalogModel> {
    vec![
        // Coding (Ollama, >= 16K context, tool calling)
        CatalogModel {
            id: "coding-qwen35-0.8b".to_string(),
            name: "Qwen3.5 0.8B".to_string(),
            category: ModelCategory::Coding,
            runtime: ModelRuntime::Ollama,
            install_ref: "qwen3.5:0.8b".to_string(),
            download_gb: 1.0,
            min_vram_gb: 0.0,
            min_ram_gb: 4.0,
            recommended_ctx: Some(16384),
            kv_cache_quant: Some("q8_0".to_string()),
            keep_alive: Some("5m".to_string()),
            license: "Apache-2.0".to_string(),
            license_url: "https://huggingface.co/Qwen/Qwen3.5-0.8B".to_string(),
            commercial_ok: true,
            tool_calling: true,
            min_tier: VramTier::CpuOnly,
            tested: false,
            test_only: true,
            note: Some("Ultra-light tool-calling fallback for CPU-only PCs (16K context).".to_string()),
            equivalent_tags: vec!["qwen3.5:0.8b-q4_k_m".to_string()],
            files: vec![],
        },
        CatalogModel {
            id: "coding-qwen35-2b".to_string(),
            name: "Qwen3.5 2B".to_string(),
            category: ModelCategory::Coding,
            runtime: ModelRuntime::Ollama,
            install_ref: "qwen3.5:2b".to_string(),
            download_gb: 2.7,
            min_vram_gb: 0.0,
            min_ram_gb: 8.0,
            recommended_ctx: Some(16384),
            kv_cache_quant: Some("q8_0".to_string()),
            keep_alive: Some("5m".to_string()),
            license: "Apache-2.0".to_string(),
            license_url: "https://huggingface.co/Qwen/Qwen3.5-2B".to_string(),
            commercial_ok: true,
            tool_calling: true,
            min_tier: VramTier::CpuOnly,
            tested: false,
            test_only: false,
            note: Some("Compact tool-calling model for CPU-only PCs (16K context).".to_string()),
            equivalent_tags: vec!["qwen3.5:2b-q4_k_m".to_string()],
            files: vec![],
        },
        CatalogModel {
            id: "coding-qwen35-4b".to_string(),
            name: "Qwen3.5 4B".to_string(),
            category: ModelCategory::Coding,
            runtime: ModelRuntime::Ollama,
            install_ref: "qwen3.5:4b".to_string(),
            download_gb: 3.3,
            min_vram_gb: 4.0,
            min_ram_gb: 8.0,
            recommended_ctx: Some(16384),
            kv_cache_quant: Some("q8_0".to_string()),
            keep_alive: Some("5m".to_string()),
            license: "Apache-2.0".to_string(),
            license_url: "https://huggingface.co/Qwen/Qwen3.5-4B".to_string(),
            commercial_ok: true,
            tool_calling: true,
            min_tier: VramTier::Low4Gb,
            tested: false,
            test_only: false,
            note: Some("Compact coding and tool-calling model for 4 GB to 6 GB GPUs.".to_string()),
            equivalent_tags: vec!["qwen3.5:4b-q4_k_m".to_string()],
            files: vec![],
        },
        CatalogModel {
            id: "coding-ornith-9b".to_string(),
            name: "Ornith 1.5 9B".to_string(),
            category: ModelCategory::Coding,
            runtime: ModelRuntime::Ollama,
            install_ref: "ornith-1.5:9b".to_string(),
            download_gb: 6.6,
            min_vram_gb: 8.0,
            min_ram_gb: 16.0,
            recommended_ctx: Some(32768),
            kv_cache_quant: Some("q8_0".to_string()),
            keep_alive: Some("5m".to_string()),
            license: "MIT".to_string(),
            license_url: "https://huggingface.co/ornith-ai/Ornith-1.5-9B".to_string(),
            commercial_ok: true,
            tool_calling: true,
            min_tier: VramTier::Mainstream8Gb,
            tested: true,
            test_only: false,
            note: Some("Tested on RTX 3050 8 GB at ~27 tokens/sec.".to_string()),
            equivalent_tags: vec![
                "local-coder:9b".to_string(),
                "ornith-1.5:9b-q4_k_m".to_string(),
            ],
            files: vec![],
        },
        CatalogModel {
            id: "coding-qwen35-9b".to_string(),
            name: "Qwen3.5 9B".to_string(),
            category: ModelCategory::Coding,
            runtime: ModelRuntime::Ollama,
            install_ref: "qwen3.5:9b".to_string(),
            download_gb: 6.6,
            min_vram_gb: 8.0,
            min_ram_gb: 16.0,
            recommended_ctx: Some(32768),
            kv_cache_quant: Some("q8_0".to_string()),
            keep_alive: Some("5m".to_string()),
            license: "Apache-2.0".to_string(),
            license_url: "https://huggingface.co/Qwen/Qwen3.5-9B".to_string(),
            commercial_ok: true,
            tool_calling: true,
            min_tier: VramTier::Mainstream8Gb,
            tested: false,
            test_only: false,
            note: Some("Strong runner-up coding model for 8 GB to 16 GB GPUs.".to_string()),
            equivalent_tags: vec!["qwen3.5:9b-q4_k_m".to_string()],
            files: vec![],
        },
        CatalogModel {
            id: "coding-qwen3-coder-30b".to_string(),
            name: "Qwen3-Coder 30B".to_string(),
            category: ModelCategory::Coding,
            runtime: ModelRuntime::Ollama,
            install_ref: "qwen3-coder:30b".to_string(),
            download_gb: 19.0,
            min_vram_gb: 20.0,
            min_ram_gb: 32.0,
            recommended_ctx: Some(65536),
            kv_cache_quant: Some("q8_0".to_string()),
            keep_alive: Some("5m".to_string()),
            license: "Apache-2.0".to_string(),
            license_url: "https://huggingface.co/Qwen/Qwen3-Coder-30B-A3B-Instruct".to_string(),
            commercial_ok: true,
            tool_calling: true,
            min_tier: VramTier::Enthusiast24Gb,
            tested: false,
            test_only: false,
            note: Some("Fast MoE coding model for 24 GB graphics cards.".to_string()),
            equivalent_tags: vec![],
            files: vec![],
        },
        CatalogModel {
            id: "coding-devstral-24b".to_string(),
            name: "Devstral Small 2 24B".to_string(),
            category: ModelCategory::Coding,
            runtime: ModelRuntime::Ollama,
            install_ref: "devstral-small-2:24b".to_string(),
            download_gb: 15.0,
            min_vram_gb: 20.0,
            min_ram_gb: 32.0,
            recommended_ctx: Some(65536),
            kv_cache_quant: Some("q8_0".to_string()),
            keep_alive: Some("5m".to_string()),
            license: "Apache-2.0".to_string(),
            license_url: "https://huggingface.co/mistralai/Devstral-Small-2-24B-Instruct-2512"
                .to_string(),
            commercial_ok: true,
            tool_calling: true,
            min_tier: VramTier::Enthusiast24Gb,
            tested: false,
            test_only: false,
            note: Some("Strong runner-up coding model for 24 GB graphics cards.".to_string()),
            equivalent_tags: vec![],
            files: vec![],
        },
        CatalogModel {
            id: "coding-ornith-35b".to_string(),
            name: "Ornith 1.5 35B".to_string(),
            category: ModelCategory::Coding,
            runtime: ModelRuntime::Ollama,
            install_ref: "ornith-1.5:35b".to_string(),
            download_gb: 23.0,
            min_vram_gb: 32.0,
            min_ram_gb: 32.0,
            recommended_ctx: Some(65536),
            kv_cache_quant: Some("q8_0".to_string()),
            keep_alive: Some("5m".to_string()),
            license: "MIT".to_string(),
            license_url: "https://huggingface.co/ornith-ai/Ornith-1.5-35B-A3B".to_string(),
            commercial_ok: true,
            tool_calling: true,
            min_tier: VramTier::Workstation32GbPlus,
            tested: false,
            test_only: false,
            note: Some("Workstation-class coding model for 32 GB+ graphics cards.".to_string()),
            equivalent_tags: vec![],
            files: vec![],
        },
        // Image (ComfyUI, native safetensors with exact verified SHA256s)
        CatalogModel {
            id: "image-z-image-turbo-int8".to_string(),
            name: "Z-Image-Turbo INT8 (6-8 GB)".to_string(),
            category: ModelCategory::Image,
            runtime: ModelRuntime::Comfyui,
            install_ref: "Comfy-Org/z_image_turbo::split_files/diffusion_models/z_image_turbo_int8_convrot.safetensors".to_string(),
            download_gb: 12.2,
            min_vram_gb: 6.0,
            min_ram_gb: 16.0,
            recommended_ctx: None,
            kv_cache_quant: None,
            keep_alive: None,
            license: "Apache-2.0".to_string(),
            license_url: "https://huggingface.co/Tongyi-MAI/Z-Image-Turbo".to_string(),
            commercial_ok: true,
            tool_calling: false,
            min_tier: VramTier::Mid6Gb,
            tested: false,
            test_only: false,
            note: Some("Native stock ComfyUI Z-Image-Turbo INT8 (diffusion + Qwen3-4B FP8 text encoder + VAE; 100% Apache-2.0). Note: int8_convrot weights require a 2026+ ComfyUI build.".to_string()),
            equivalent_tags: vec![],
            files: vec![
                ModelFile {
                    name: "z_image_turbo_int8_convrot.safetensors".to_string(),
                    repo: "Comfy-Org/z_image_turbo".to_string(),
                    path: "split_files/diffusion_models/z_image_turbo_int8_convrot.safetensors"
                        .to_string(),
                    size_bytes: 6_201_001_296,
                    sha256: "be517ebd47c912a5626a588e1aeea43e6be4a43c0cdcd2b48a2a780d9f358635"
                        .to_string(),
                    license: "Apache-2.0".to_string(),
                    license_url: "https://huggingface.co/Tongyi-MAI/Z-Image-Turbo".to_string(),
                },
                ModelFile {
                    name: "qwen_3_4b_fp8_mixed.safetensors".to_string(),
                    repo: "Comfy-Org/z_image_turbo".to_string(),
                    path: "split_files/text_encoders/qwen_3_4b_fp8_mixed.safetensors".to_string(),
                    size_bytes: 5_631_994_051,
                    sha256: "72450b19758172c5a7273cf7de729d1c17e7f434a104a00167624cba94f68f15"
                        .to_string(),
                    license: "Apache-2.0".to_string(),
                    license_url: "https://huggingface.co/Qwen/Qwen3-4B".to_string(),
                },
                ModelFile {
                    name: "ae.safetensors".to_string(),
                    repo: "Comfy-Org/z_image_turbo".to_string(),
                    path: "split_files/vae/ae.safetensors".to_string(),
                    size_bytes: 335_304_388,
                    sha256: "afc8e28272cd15db3919bacdb6918ce9c1ed22e96cb12c4d5ed0fba823529e38"
                        .to_string(),
                    license: "Apache-2.0".to_string(),
                    license_url: "https://huggingface.co/black-forest-labs/FLUX.1-schnell"
                        .to_string(),
                },
            ],
        },
        CatalogModel {
            id: "image-flux1-schnell-fp8".to_string(),
            name: "FLUX.1-schnell FP8 (all-in-one)".to_string(),
            category: ModelCategory::Image,
            runtime: ModelRuntime::Comfyui,
            install_ref: "Comfy-Org/flux1-schnell::flux1-schnell-fp8.safetensors".to_string(),
            download_gb: 17.2,
            min_vram_gb: 8.0,
            min_ram_gb: 16.0,
            recommended_ctx: None,
            kv_cache_quant: None,
            keep_alive: None,
            license: "Apache-2.0".to_string(),
            license_url: "https://huggingface.co/Comfy-Org/flux1-schnell".to_string(),
            commercial_ok: true,
            tool_calling: false,
            min_tier: VramTier::Mainstream8Gb,
            tested: false,
            test_only: false,
            note: Some("Native ComfyUI all-in-one checkpoint (FLUX.1-schnell FP8 + CLIP-L + T5-XXL FP8 + VAE).".to_string()),
            equivalent_tags: vec![],
            files: vec![ModelFile {
                name: "flux1-schnell-fp8.safetensors".to_string(),
                repo: "Comfy-Org/flux1-schnell".to_string(),
                path: "flux1-schnell-fp8.safetensors".to_string(),
                size_bytes: 17_236_328_572,
                sha256: "ead426278b49030e9da5df862994f25ce94ab2ee4df38b556ddddb3db093bf72"
                    .to_string(),
                license: "Apache-2.0 (FLUX.1-schnell & T5-XXL: Apache-2.0; CLIP-L: MIT)"
                    .to_string(),
                license_url: "https://huggingface.co/Comfy-Org/flux1-schnell".to_string(),
            }],
        },
        CatalogModel {
            id: "image-flux1-schnell-full".to_string(),
            name: "FLUX.1-schnell BF16 + encoders".to_string(),
            category: ModelCategory::Image,
            runtime: ModelRuntime::Comfyui,
            install_ref: "Comfy-Org/flux1-schnell::flux1-schnell.safetensors".to_string(),
            download_gb: 28.9,
            min_vram_gb: 24.0,
            min_ram_gb: 32.0,
            recommended_ctx: None,
            kv_cache_quant: None,
            keep_alive: None,
            license: "Apache-2.0".to_string(),
            license_url: "https://huggingface.co/Comfy-Org/flux1-schnell".to_string(),
            commercial_ok: true,
            tool_calling: false,
            min_tier: VramTier::Enthusiast24Gb,
            tested: false,
            test_only: false,
            note: Some("Native ComfyUI BF16 FLUX.1-schnell with T5-XXL FP8 and CLIP-L encoders.".to_string()),
            equivalent_tags: vec![],
            files: vec![
                ModelFile {
                    name: "flux1-schnell.safetensors".to_string(),
                    repo: "Comfy-Org/flux1-schnell".to_string(),
                    path: "flux1-schnell.safetensors".to_string(),
                    size_bytes: 23_782_506_688,
                    sha256: "9403429e0052277ac2a87ad800adece5481eecefd9ed334e1f348723621d2a0a"
                        .to_string(),
                    license: "Apache-2.0".to_string(),
                    license_url: "https://huggingface.co/Comfy-Org/flux1-schnell".to_string(),
                },
                ModelFile {
                    name: "t5xxl_fp8_e4m3fn.safetensors".to_string(),
                    repo: "comfyanonymous/flux_text_encoders".to_string(),
                    path: "t5xxl_fp8_e4m3fn.safetensors".to_string(),
                    size_bytes: 4_893_934_904,
                    sha256: "7d330da4816157540d6bb7838bf63a0f02f573fc48ca4d8de34bb0cbfd514f09"
                        .to_string(),
                    license: "Apache-2.0".to_string(),
                    license_url: "https://huggingface.co/comfyanonymous/flux_text_encoders"
                        .to_string(),
                },
                ModelFile {
                    name: "clip_l.safetensors".to_string(),
                    repo: "comfyanonymous/flux_text_encoders".to_string(),
                    path: "clip_l.safetensors".to_string(),
                    size_bytes: 246_144_152,
                    sha256: "660c6f5b1abae9dc498ac2d21e1347d2abdb0cf6c0c0c8576cd796491d9a6cdd"
                        .to_string(),
                    license: "MIT".to_string(),
                    license_url: "https://huggingface.co/comfyanonymous/flux_text_encoders"
                        .to_string(),
                },
            ],
        },
        // Video (ComfyUI, native safetensors with all components & SHA256s)
        CatalogModel {
            id: "video-wan21-1.3b-fp16".to_string(),
            name: "Wan2.1 1.3B (480p)".to_string(),
            category: ModelCategory::Video,
            runtime: ModelRuntime::Comfyui,
            install_ref: "Comfy-Org/Wan_2.1_ComfyUI_repackaged::split_files/diffusion_models/wan2.1_t2v_1.3B_fp16.safetensors".to_string(),
            download_gb: 9.8,
            min_vram_gb: 8.0,
            min_ram_gb: 16.0,
            recommended_ctx: None,
            kv_cache_quant: None,
            keep_alive: None,
            license: "Apache-2.0".to_string(),
            license_url: "https://huggingface.co/Comfy-Org/Wan_2.1_ComfyUI_repackaged".to_string(),
            commercial_ok: true,
            tool_calling: false,
            min_tier: VramTier::Mainstream8Gb,
            tested: false,
            test_only: false,
            note: Some("Short 480p local video generation (diffusion + UMT5-XXL FP8 + VAE).".to_string()),
            equivalent_tags: vec![],
            files: vec![
                ModelFile {
                    name: "wan2.1_t2v_1.3B_fp16.safetensors".to_string(),
                    repo: "Comfy-Org/Wan_2.1_ComfyUI_repackaged".to_string(),
                    path: "split_files/diffusion_models/wan2.1_t2v_1.3B_fp16.safetensors"
                        .to_string(),
                    size_bytes: 2_838_303_560,
                    sha256: "be531024cd9018cb5b48c40cfbb6a6191645b1c792eb8bf4f8c1c6e10f924dc5"
                        .to_string(),
                    license: "Apache-2.0".to_string(),
                    license_url: "https://huggingface.co/Comfy-Org/Wan_2.1_ComfyUI_repackaged"
                        .to_string(),
                },
                wan_umt5_file(),
                wan_vae_file(),
            ],
        },
        CatalogModel {
            id: "video-wan21-1.3b-bf16".to_string(),
            name: "Wan2.1 1.3B BF16 (480p)".to_string(),
            category: ModelCategory::Video,
            runtime: ModelRuntime::Comfyui,
            install_ref: "Comfy-Org/Wan_2.1_ComfyUI_repackaged::split_files/diffusion_models/wan2.1_t2v_1.3B_bf16.safetensors".to_string(),
            download_gb: 9.8,
            min_vram_gb: 12.0,
            min_ram_gb: 16.0,
            recommended_ctx: None,
            kv_cache_quant: None,
            keep_alive: None,
            license: "Apache-2.0".to_string(),
            license_url: "https://huggingface.co/Comfy-Org/Wan_2.1_ComfyUI_repackaged".to_string(),
            commercial_ok: true,
            tool_calling: false,
            min_tier: VramTier::High12To16Gb,
            tested: false,
            test_only: false,
            note: Some("BF16 480p local video generation (diffusion + UMT5-XXL FP8 + VAE).".to_string()),
            equivalent_tags: vec![],
            files: vec![
                ModelFile {
                    name: "wan2.1_t2v_1.3B_bf16.safetensors".to_string(),
                    repo: "Comfy-Org/Wan_2.1_ComfyUI_repackaged".to_string(),
                    path: "split_files/diffusion_models/wan2.1_t2v_1.3B_bf16.safetensors"
                        .to_string(),
                    size_bytes: 2_838_104_528,
                    sha256: "6f999b0d6cb9a72b3d98ac386ed96f57f8cecae13994a69232514ea4974ad5fd"
                        .to_string(),
                    license: "Apache-2.0".to_string(),
                    license_url: "https://huggingface.co/Comfy-Org/Wan_2.1_ComfyUI_repackaged"
                        .to_string(),
                },
                wan_umt5_file(),
                wan_vae_file(),
            ],
        },
        CatalogModel {
            id: "video-wan21-14b-fp8".to_string(),
            name: "Wan2.1 14B FP8 (480p/720p)".to_string(),
            category: ModelCategory::Video,
            runtime: ModelRuntime::Comfyui,
            install_ref: "Comfy-Org/Wan_2.1_ComfyUI_repackaged::split_files/diffusion_models/wan2.1_t2v_14B_fp8_e4m3fn.safetensors".to_string(),
            download_gb: 21.3,
            min_vram_gb: 24.0,
            min_ram_gb: 32.0,
            recommended_ctx: None,
            kv_cache_quant: None,
            keep_alive: None,
            license: "Apache-2.0".to_string(),
            license_url: "https://huggingface.co/Comfy-Org/Wan_2.1_ComfyUI_repackaged".to_string(),
            commercial_ok: true,
            tool_calling: false,
            min_tier: VramTier::Enthusiast24Gb,
            tested: false,
            test_only: false,
            note: Some("Higher-detail 480p/720p local video generation (diffusion + UMT5-XXL FP8 + VAE).".to_string()),
            equivalent_tags: vec![],
            files: vec![
                ModelFile {
                    name: "wan2.1_t2v_14B_fp8_e4m3fn.safetensors".to_string(),
                    repo: "Comfy-Org/Wan_2.1_ComfyUI_repackaged".to_string(),
                    path: "split_files/diffusion_models/wan2.1_t2v_14B_fp8_e4m3fn.safetensors"
                        .to_string(),
                    size_bytes: 14_289_605_920,
                    sha256: "2ee88ab18d7ed7691c5b7f8bdc3d0a9815e6efe75499287564830fd209d3cdfb"
                        .to_string(),
                    license: "Apache-2.0".to_string(),
                    license_url: "https://huggingface.co/Comfy-Org/Wan_2.1_ComfyUI_repackaged"
                        .to_string(),
                },
                wan_umt5_file(),
                wan_vae_file(),
            ],
        },
    ]
}

fn find_model(id: &str) -> Option<CatalogModel> {
    catalog().into_iter().find(|m| m.id == id)
}

fn needed_disk_mb(download_gb: f64) -> u64 {
    ((download_gb + 2.0) * 1024.0).ceil() as u64
}

fn has_ram_gb(hw: &HardwareProfile, target_gb: f64) -> bool {
    if target_gb <= 0.0 {
        return true;
    }
    // Allow 6% OS/BIOS reserved margin on real PCs (e.g., 15.6 GB reports as 16 GB, 31.2 GB as 32 GB).
    let min_mb = (target_gb * 1024.0 * 0.94) as u64;
    hw.ram_mb >= min_mb
}

/// Match an installed Ollama tag against a catalog model's `install_ref` or
/// `equivalent_tags` (case-insensitively on exact tag, quantization suffix
/// prefix, or equivalent tag).
pub fn find_installed_ollama_match(
    installed_ollama: &[String],
    model: &CatalogModel,
) -> Option<String> {
    if model.runtime != ModelRuntime::Ollama {
        return None;
    }
    let candidates = std::iter::once(model.install_ref.as_str())
        .chain(model.equivalent_tags.iter().map(String::as_str));

    for cand in candidates {
        let wanted = cand.trim().to_ascii_lowercase();
        if wanted.is_empty() {
            continue;
        }
        let dash_prefix = format!("{wanted}-");
        let under_prefix = format!("{wanted}_");
        let latest_tag = if wanted.contains(':') {
            None
        } else {
            Some(format!("{wanted}:latest"))
        };
        for raw in installed_ollama {
            let trimmed = raw.trim();
            let lower = trimmed.to_ascii_lowercase();
            if lower == wanted
                || lower.starts_with(&dash_prefix)
                || lower.starts_with(&under_prefix)
                || latest_tag.as_deref() == Some(lower.as_str())
            {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CategoryRecommendation {
    pub category: String,
    pub supported_locally: bool,
    pub recommended: Option<CatalogModel>,
    pub runner_up: Option<CatalogModel>,
    pub installed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installed_match: Option<String>,
    pub enough_disk: bool,
    pub can_one_click_install: bool,
    pub install_note: Option<String>,
    pub reason: String,
    pub warning: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecommendationsResponse {
    pub hardware: HardwareProfile,
    pub coding: CategoryRecommendation,
    pub image: CategoryRecommendation,
    pub video: CategoryRecommendation,
    pub override_mode: RouteOverride,
    pub ollama_running: bool,
    pub installed_ollama: Vec<String>,
    pub kv_cache_note: String,
}

fn build_category_recommendation(
    category: ModelCategory,
    hw: &HardwareProfile,
    installed_ollama: &[String],
    rec_id: Option<&str>,
    runner_up_id: Option<&str>,
    reason: String,
    mut base_warning: Option<String>,
) -> CategoryRecommendation {
    let recommended = rec_id.and_then(find_model).filter(|m| !m.test_only);
    let runner_up = runner_up_id.and_then(find_model).filter(|m| !m.test_only);
    let supported_locally = recommended.is_some();

    let (installed, installed_match, enough_disk, can_one_click_install, install_note) =
        match &recommended {
            Some(model) => {
                let matched = find_installed_ollama_match(installed_ollama, model);
                let installed = matched.is_some();
                let needed = needed_disk_mb(model.download_gb);
                let enough_disk = if hw.free_disk_mb == 0 {
                    if base_warning.is_none() {
                        base_warning = Some(
                            "Free disk space could not be measured; check room before downloading."
                                .to_string(),
                        );
                    }
                    false
                } else if hw.free_disk_mb < needed {
                    // Prefer the actionable low-disk warning (single concise line per card).
                    base_warning = Some(format!(
                        "Needs {:.1} GB free (including 2 GB headroom); {:.1} GB free now.",
                        model.download_gb + 2.0,
                        hw.free_disk_mb as f64 / 1024.0
                    ));
                    false
                } else {
                    true
                };
                let can_one_click =
                    matches!(model.runtime, ModelRuntime::Ollama | ModelRuntime::Comfyui);
                (installed, matched, enough_disk, can_one_click, None)
            }
            None => (false, None, hw.free_disk_mb > 0, false, None),
        };

    CategoryRecommendation {
        category: category.as_str().to_string(),
        supported_locally,
        recommended,
        runner_up,
        installed,
        installed_match,
        enough_disk,
        can_one_click_install,
        install_note,
        reason,
        warning: base_warning,
    }
}

/// Recommend best-fit Coding, Image, and Video models for the given hardware profile.
pub fn recommend_for_hardware(
    hw: &HardwareProfile,
    installed_ollama: &[String],
) -> RecommendationsResponse {
    let (coding_rec, coding_ru, coding_reason, coding_warn) = match hw.tier {
        VramTier::CpuOnly => (
            Some("coding-qwen35-2b"),
            None,
            "Best fit for a CPU-only PC: Qwen3.5 2B supports tool calling with a 16K context window.".to_string(),
            Some("Runs on your processor, so replies will be slow. Free cloud AI is faster for non-private tasks.".to_string()),
        ),
        VramTier::Low4Gb | VramTier::Mid6Gb => (
            Some("coding-qwen35-4b"),
            Some("coding-qwen35-2b"),
            format!("Best fit for your {}: Qwen3.5 4B supports tool calling with a 16K context window.", hw.tier_label),
            None,
        ),
        VramTier::Mainstream8Gb | VramTier::High12To16Gb => (
            Some("coding-ornith-9b"),
            Some("coding-qwen35-9b"),
            "Best fit for 8-16 GB graphics memory: MIT-licensed, 32K context, tested on RTX 3050 8 GB at ~27 tokens/sec.".to_string(),
            None,
        ),
        VramTier::Enthusiast24Gb => (
            Some("coding-qwen3-coder-30b"),
            Some("coding-devstral-24b"),
            "Best fit for a 24 GB graphics card: fast MoE coding model with a 64K context window.".to_string(),
            None,
        ),
        VramTier::Workstation32GbPlus => (
            Some("coding-ornith-35b"),
            Some("coding-qwen3-coder-30b"),
            "Best fit for 32 GB+ graphics memory: MIT-licensed coding model with a 64K context window.".to_string(),
            None,
        ),
    };

    // Stock ComfyUI Z-Image-Turbo INT8 fits 6-8 GB VRAM + 16 GB RAM (12.2 GB, 100% Apache-2.0).
    // FLUX.1-schnell FP8 fits 12-16 GB VRAM + 16 GB RAM (or 8 GB VRAM + 24 GB+ RAM as runner-up).
    // FLUX.1-schnell BF16 + encoders fits 24 GB+ VRAM + 32 GB+ RAM.
    let (image_rec, image_ru, image_reason, image_warn) = match hw.tier {
        VramTier::CpuOnly | VramTier::Low4Gb => (
            None,
            None,
            "Needs at least 6 GB VRAM and 16 GB RAM for stock ComfyUI Z-Image-Turbo.".to_string(),
            None,
        ),
        VramTier::Mid6Gb => {
            if has_ram_gb(hw, 16.0) {
                (
                    Some("image-z-image-turbo-int8"),
                    None,
                    "Native stock ComfyUI Z-Image-Turbo INT8 fits 6 GB VRAM + 16 GB RAM (12.2 GB, 100% Apache-2.0).".to_string(),
                    None,
                )
            } else {
                (
                    None,
                    None,
                    "Needs at least 6 GB VRAM and 16 GB RAM for stock ComfyUI Z-Image-Turbo."
                        .to_string(),
                    None,
                )
            }
        }
        VramTier::Mainstream8Gb => {
            if has_ram_gb(hw, 24.0) {
                (
                    Some("image-z-image-turbo-int8"),
                    Some("image-flux1-schnell-fp8"),
                    "Native stock ComfyUI Z-Image-Turbo INT8 fits 8 GB VRAM cleanly (12.2 GB, 100% Apache-2.0); FLUX.1-schnell FP8 is also available as a runner-up with 24 GB+ RAM.".to_string(),
                    None,
                )
            } else if has_ram_gb(hw, 16.0) {
                (
                    Some("image-z-image-turbo-int8"),
                    None,
                    "Native stock ComfyUI Z-Image-Turbo INT8 fits 8 GB VRAM + 16 GB RAM cleanly (12.2 GB, 100% Apache-2.0).".to_string(),
                    None,
                )
            } else {
                (
                    None,
                    None,
                    "Needs at least 6 GB VRAM and 16 GB RAM for stock ComfyUI Z-Image-Turbo."
                        .to_string(),
                    None,
                )
            }
        }
        VramTier::High12To16Gb => {
            if has_ram_gb(hw, 16.0) {
                (
                    Some("image-flux1-schnell-fp8"),
                    Some("image-z-image-turbo-int8"),
                    "Native stock ComfyUI FLUX.1-schnell FP8 all-in-one checkpoint fits 12-16 GB VRAM + 16 GB RAM.".to_string(),
                    None,
                )
            } else {
                (
                    None,
                    None,
                    "Needs at least 6 GB VRAM and 16 GB RAM for stock ComfyUI Z-Image-Turbo."
                        .to_string(),
                    None,
                )
            }
        }
        VramTier::Enthusiast24Gb | VramTier::Workstation32GbPlus => {
            if has_ram_gb(hw, 32.0) {
                (
                    Some("image-flux1-schnell-full"),
                    Some("image-flux1-schnell-fp8"),
                    "Native stock ComfyUI FLUX.1-schnell BF16 with full text encoders fits 24 GB+ VRAM and 32 GB+ RAM.".to_string(),
                    None,
                )
            } else if has_ram_gb(hw, 16.0) {
                (
                    Some("image-flux1-schnell-fp8"),
                    Some("image-z-image-turbo-int8"),
                    "Native stock ComfyUI FLUX.1-schnell FP8 fits 24 GB+ VRAM with 16 GB RAM (BF16 needs 32 GB RAM).".to_string(),
                    None,
                )
            } else {
                (
                    None,
                    None,
                    "Needs at least 6 GB VRAM and 16 GB RAM for stock ComfyUI Z-Image-Turbo."
                        .to_string(),
                    None,
                )
            }
        }
    };

    // Wan2.1 1.3B needs 8 GB+ VRAM and 16 GB+ RAM; Wan2.1 14B FP8 needs 24 GB+ VRAM and 32 GB+ RAM.
    let (video_rec, video_ru, video_reason, video_warn) = match hw.tier {
        VramTier::CpuOnly | VramTier::Low4Gb | VramTier::Mid6Gb => (
            None,
            None,
            "Needs at least 8 GB VRAM and 16 GB RAM for local Wan2.1 video.".to_string(),
            None,
        ),
        VramTier::Mainstream8Gb => {
            if has_ram_gb(hw, 16.0) {
                (
                    Some("video-wan21-1.3b-fp16"),
                    None,
                    "Short 480p Wan2.1 1.3B video generation fits 8 GB VRAM + 16 GB RAM."
                        .to_string(),
                    None,
                )
            } else {
                (
                    None,
                    None,
                    "Needs at least 8 GB VRAM and 16 GB RAM for local Wan2.1 video.".to_string(),
                    None,
                )
            }
        }
        VramTier::High12To16Gb => {
            if has_ram_gb(hw, 16.0) {
                (
                    Some("video-wan21-1.3b-bf16"),
                    Some("video-wan21-1.3b-fp16"),
                    "BF16 480p Wan2.1 1.3B fits 12-16 GB VRAM + 16 GB RAM.".to_string(),
                    None,
                )
            } else {
                (
                    None,
                    None,
                    "Needs at least 16 GB system RAM for local Wan2.1 video.".to_string(),
                    None,
                )
            }
        }
        VramTier::Enthusiast24Gb | VramTier::Workstation32GbPlus => {
            if has_ram_gb(hw, 32.0) {
                (
                    Some("video-wan21-14b-fp8"),
                    Some("video-wan21-1.3b-bf16"),
                    "Higher-detail 480p/720p Wan2.1 14B FP8 fits 24 GB+ VRAM and 32 GB+ RAM."
                        .to_string(),
                    None,
                )
            } else if has_ram_gb(hw, 16.0) {
                (
                    Some("video-wan21-1.3b-bf16"),
                    Some("video-wan21-1.3b-fp16"),
                    "Wan2.1 1.3B BF16 fits 16 GB RAM (Wan2.1 14B FP8 needs 32 GB RAM)."
                        .to_string(),
                    None,
                )
            } else {
                (
                    None,
                    None,
                    "Needs at least 16 GB system RAM for local Wan2.1 video.".to_string(),
                    None,
                )
            }
        }
    };

    RecommendationsResponse {
        hardware: hw.clone(),
        coding: build_category_recommendation(
            ModelCategory::Coding,
            hw,
            installed_ollama,
            coding_rec,
            coding_ru,
            coding_reason,
            coding_warn,
        ),
        image: build_category_recommendation(
            ModelCategory::Image,
            hw,
            installed_ollama,
            image_rec,
            image_ru,
            image_reason,
            image_warn,
        ),
        video: build_category_recommendation(
            ModelCategory::Video,
            hw,
            installed_ollama,
            video_rec,
            video_ru,
            video_reason,
            video_warn,
        ),
        override_mode: RouteOverride::Auto,
        ollama_running: false,
        installed_ollama: installed_ollama.to_vec(),
        kv_cache_note: KV_CACHE_HONEST_NOTE.to_string(),
    }
}

// ---------------------------------------------------------------------------
// Local-vs-cloud routing & saved preferences
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RouteOverride {
    #[default]
    Auto,
    #[serde(alias = "local_only")]
    ForceLocal,
    ForceCloud,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrivacyLevel {
    Private,
    Public,
    #[default]
    Unclear,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobComplexity {
    Light,
    #[default]
    Standard,
    Heavy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RouteTarget {
    Local,
    FreeCloud,
    PaidCloud,
    NeedsPaidApproval,
    BlockedPrivacy,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RouteRequest {
    pub category: ModelCategory,
    #[serde(default)]
    pub privacy: PrivacyLevel,
    #[serde(default)]
    pub override_mode: RouteOverride,
    #[serde(default)]
    pub complexity: JobComplexity,
    #[serde(default)]
    pub paid_cloud_approved: bool,
    #[serde(default)]
    pub free_cloud_available: bool,
    #[serde(default)]
    pub paid_cloud_available: bool,
    #[serde(default)]
    pub installed_ollama: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RouteDecision {
    pub target: RouteTarget,
    pub category: ModelCategory,
    pub model: Option<CatalogModel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installed_match: Option<String>,
    pub needs_install: bool,
    pub needs_confirmation: bool,
    pub reason: String,
    pub warning: Option<String>,
}

fn category_rec(recs: &RecommendationsResponse, category: ModelCategory) -> &CategoryRecommendation {
    match category {
        ModelCategory::Coding => &recs.coding,
        ModelCategory::Image => &recs.image,
        ModelCategory::Video => &recs.video,
    }
}

fn blocked_privacy_message(category: ModelCategory) -> String {
    match category {
        ModelCategory::Video => "This job is private, so OSminiAI will never send it online. Your current hardware cannot run local video generation (needs at least 8 GB VRAM and 16 GB RAM).".to_string(),
        ModelCategory::Image => "This job is private, so OSminiAI will never send it online. Your current hardware cannot run local image generation (needs at least 6 GB VRAM and 16 GB RAM for stock ComfyUI Z-Image-Turbo).".to_string(),
        ModelCategory::Coding => "This job is private, so OSminiAI will never send it online, and no local coding model is available for this hardware.".to_string(),
    }
}

fn paid_or_approval(
    req: &RouteRequest,
    approved_reason: String,
    approval_reason: String,
) -> RouteDecision {
    if req.paid_cloud_approved {
        RouteDecision {
            target: RouteTarget::PaidCloud,
            category: req.category,
            model: None,
            installed_match: None,
            needs_install: false,
            needs_confirmation: false,
            reason: approved_reason,
            warning: Some("This job uses a paid cloud service that you approved. Costs depend on job length.".to_string()),
        }
    } else {
        RouteDecision {
            target: RouteTarget::NeedsPaidApproval,
            category: req.category,
            model: None,
            installed_match: None,
            needs_install: false,
            needs_confirmation: true,
            reason: approval_reason,
            warning: Some("Paid cloud services can cost money. Approve explicitly before sending this job online.".to_string()),
        }
    }
}

/// Decide whether a job should run locally, in free cloud, in paid cloud,
/// wait for paid approval, or stop to protect privacy.
pub fn route_job(hw: &HardwareProfile, req: &RouteRequest) -> RouteDecision {
    let recs = recommend_for_hardware(hw, &req.installed_ollama);
    let cat = category_rec(&recs, req.category);

    // Hard rule 1: Private jobs NEVER go to any cloud (even if ForceCloud is set).
    if req.privacy == PrivacyLevel::Private {
        if cat.supported_locally {
            let reason = if req.override_mode == RouteOverride::ForceCloud {
                "This job is private, so OSminiAI ignored the online preference and kept it on this PC.".to_string()
            } else {
                "This job is private, so OSminiAI will run it only on this PC.".to_string()
            };
            return RouteDecision {
                target: RouteTarget::Local,
                category: req.category,
                model: cat.recommended.clone(),
                installed_match: cat.installed_match.clone(),
                needs_install: !cat.installed,
                needs_confirmation: false,
                reason,
                warning: cat.warning.clone(),
            };
        }
        return RouteDecision {
            target: RouteTarget::BlockedPrivacy,
            category: req.category,
            model: None,
            installed_match: None,
            needs_install: false,
            needs_confirmation: false,
            reason: blocked_privacy_message(req.category),
            warning: cat.warning.clone(),
        };
    }

    // Hard rule 2: Unclear privacy is handled cautiously; prefer Local and never auto-send to PaidCloud.
    if req.privacy == PrivacyLevel::Unclear {
        if cat.supported_locally {
            return RouteDecision {
                target: RouteTarget::Local,
                category: req.category,
                model: cat.recommended.clone(),
                installed_match: cat.installed_match.clone(),
                needs_install: !cat.installed,
                needs_confirmation: true,
                reason: "It is not clear whether this job contains private material, so OSminiAI kept it on this PC. Confirm that nothing private is included if you want to send it online.".to_string(),
                warning: cat.warning.clone(),
            };
        }
        if req.free_cloud_available {
            return RouteDecision {
                target: RouteTarget::FreeCloud,
                category: req.category,
                model: None,
                installed_match: None,
                needs_install: false,
                needs_confirmation: true,
                reason: "This PC cannot run this category locally. Confirm that nothing private is included before sending it to free online AI.".to_string(),
                warning: Some("Privacy is not marked as public yet. Confirm before sending this job online.".to_string()),
            };
        }
        if req.paid_cloud_available {
            return RouteDecision {
                target: RouteTarget::NeedsPaidApproval,
                category: req.category,
                model: None,
                installed_match: None,
                needs_install: false,
                needs_confirmation: true,
                reason: "This PC cannot run this category locally, and privacy is unclear. Confirm it is not private and approve paid cloud charges before running it online.".to_string(),
                warning: Some("Unclear jobs are never sent to paid cloud automatically. Paid cloud services can cost money.".to_string()),
            };
        }
        return RouteDecision {
            target: RouteTarget::BlockedPrivacy,
            category: req.category,
            model: None,
            installed_match: None,
            needs_install: false,
            needs_confirmation: true,
            reason: "This PC cannot run this category locally and no online service is configured. Also confirm whether this job is private before enabling online AI.".to_string(),
            warning: cat.warning.clone(),
        };
    }

    // Public jobs below: respect ForceLocal / ForceCloud / Auto and PaidCloud guardrail.
    match req.override_mode {
        RouteOverride::ForceLocal => {
            if cat.supported_locally {
                let warning = if req.complexity == JobComplexity::Heavy && hw.tier <= VramTier::Mid6Gb
                {
                    Some(
                        "Heavy job for this graphics memory; local replies may be slower than online AI."
                            .to_string(),
                    )
                } else {
                    cat.warning.clone()
                };
                RouteDecision {
                    target: RouteTarget::Local,
                    category: req.category,
                    model: cat.recommended.clone(),
                    installed_match: cat.installed_match.clone(),
                    needs_install: !cat.installed,
                    needs_confirmation: false,
                    reason: "Staying on this PC because you selected 'Prefer this PC'.".to_string(),
                    warning,
                }
            } else {
                RouteDecision {
                    target: RouteTarget::Local,
                    category: req.category,
                    model: None,
                    installed_match: None,
                    needs_install: false,
                    needs_confirmation: false,
                    reason: format!(
                        "You selected 'Prefer this PC', but your current hardware ({}) cannot run local {} generation. Switch to Auto or Prefer online for non-private jobs.",
                        hw.tier_label,
                        req.category.as_str()
                    ),
                    warning: cat.warning.clone(),
                }
            }
        }
        RouteOverride::ForceCloud => {
            if req.free_cloud_available {
                RouteDecision {
                    target: RouteTarget::FreeCloud,
                    category: req.category,
                    model: None,
                    installed_match: None,
                    needs_install: false,
                    needs_confirmation: false,
                    reason: "Routing this non-private job to free cloud AI because you selected 'Prefer online'.".to_string(),
                    warning: None,
                }
            } else if req.paid_cloud_available {
                paid_or_approval(
                    req,
                    "Routing this non-private job to your approved paid cloud service because you selected 'Prefer online' and no free cloud service is configured.".to_string(),
                    "You selected 'Prefer online', no free cloud service is configured, and paid cloud needs your OK before spending money.".to_string(),
                )
            } else if cat.supported_locally {
                RouteDecision {
                    target: RouteTarget::Local,
                    category: req.category,
                    model: cat.recommended.clone(),
                    installed_match: cat.installed_match.clone(),
                    needs_install: !cat.installed,
                    needs_confirmation: false,
                    reason: "You selected 'Prefer online', but no online AI service is configured yet, so OSminiAI fell back to this PC.".to_string(),
                    warning: cat.warning.clone(),
                }
            } else {
                RouteDecision {
                    target: RouteTarget::Local,
                    category: req.category,
                    model: None,
                    installed_match: None,
                    needs_install: false,
                    needs_confirmation: false,
                    reason: format!(
                        "No online AI service is configured, and your current hardware ({}) cannot run local {} generation.",
                        hw.tier_label,
                        req.category.as_str()
                    ),
                    warning: cat.warning.clone(),
                }
            }
        }
        RouteOverride::Auto => match req.category {
            ModelCategory::Coding => {
                if hw.tier >= VramTier::Low4Gb {
                    if req.complexity == JobComplexity::Heavy
                        && hw.tier <= VramTier::Mid6Gb
                        && req.free_cloud_available
                    {
                        return RouteDecision {
                            target: RouteTarget::FreeCloud,
                            category: req.category,
                            model: None,
                            installed_match: None,
                            needs_install: false,
                            needs_confirmation: false,
                            reason: "Heavy coding on 4-6 GB graphics memory is faster in free cloud AI. Choose 'Prefer this PC' if you want to keep it local.".to_string(),
                            warning: None,
                        };
                    }
                    let warning = if req.complexity == JobComplexity::Heavy
                        && hw.tier <= VramTier::Mid6Gb
                    {
                        Some("Heavy coding may be tight on 4-6 GB graphics memory.".to_string())
                    } else {
                        cat.warning.clone()
                    };
                    RouteDecision {
                        target: RouteTarget::Local,
                        category: req.category,
                        model: cat.recommended.clone(),
                        installed_match: cat.installed_match.clone(),
                        needs_install: !cat.installed,
                        needs_confirmation: false,
                        reason: format!(
                            "Your {} can run local coding well, so OSminiAI chose {}.",
                            hw.tier_label,
                            cat.recommended
                                .as_ref()
                                .map(|m| m.name.as_str())
                                .unwrap_or("a local model")
                        ),
                        warning,
                    }
                } else if req.complexity == JobComplexity::Light {
                    RouteDecision {
                        target: RouteTarget::Local,
                        category: req.category,
                        model: cat.recommended.clone(),
                        installed_match: cat.installed_match.clone(),
                        needs_install: !cat.installed,
                        needs_confirmation: false,
                        reason: "Light coding can run locally on your CPU with Qwen3.5 2B."
                            .to_string(),
                        warning: cat.warning.clone().or_else(|| {
                            Some("Running on CPU without a graphics card will be slow.".to_string())
                        }),
                    }
                } else if req.free_cloud_available {
                    RouteDecision {
                        target: RouteTarget::FreeCloud,
                        category: req.category,
                        model: None,
                        installed_match: None,
                        needs_install: false,
                        needs_confirmation: false,
                        reason: "Standard and heavy coding is slow on a CPU-only PC, so OSminiAI chose free cloud AI for this non-private job.".to_string(),
                        warning: None,
                    }
                } else {
                    RouteDecision {
                        target: RouteTarget::Local,
                        category: req.category,
                        model: cat.recommended.clone(),
                        installed_match: cat.installed_match.clone(),
                        needs_install: !cat.installed,
                        needs_confirmation: false,
                        reason: "No free cloud service is configured, so this coding job will run locally on your CPU.".to_string(),
                        warning: Some("Running coding models on a CPU-only PC is slow, especially for standard or heavy tasks.".to_string()),
                    }
                }
            }
            ModelCategory::Image => {
                if cat.supported_locally {
                    RouteDecision {
                        target: RouteTarget::Local,
                        category: req.category,
                        model: cat.recommended.clone(),
                        installed_match: cat.installed_match.clone(),
                        needs_install: !cat.installed,
                        needs_confirmation: false,
                        reason: format!(
                            "Your {} can generate images locally using {}.",
                            hw.tier_label,
                            cat.recommended
                                .as_ref()
                                .map(|m| m.name.as_str())
                                .unwrap_or("ComfyUI")
                        ),
                        warning: cat.warning.clone(),
                    }
                } else if req.free_cloud_available {
                    RouteDecision {
                        target: RouteTarget::FreeCloud,
                        category: req.category,
                        model: None,
                        installed_match: None,
                        needs_install: false,
                        needs_confirmation: false,
                        reason: "This PC does not meet local ComfyUI image memory requirements, so OSminiAI chose free cloud AI for this non-private job.".to_string(),
                        warning: None,
                    }
                } else if req.paid_cloud_available {
                    paid_or_approval(
                        req,
                        "This PC cannot run stock ComfyUI images locally; routing to your approved paid cloud service.".to_string(),
                        "This PC cannot run stock ComfyUI images locally, and only a paid cloud service is configured. Approve paid cloud charges to continue.".to_string(),
                    )
                } else {
                    RouteDecision {
                        target: RouteTarget::Local,
                        category: req.category,
                        model: None,
                        installed_match: None,
                        needs_install: false,
                        needs_confirmation: false,
                        reason: "Needs at least 6 GB VRAM and 16 GB RAM for stock ComfyUI Z-Image-Turbo, and no online image service is configured.".to_string(),
                        warning: cat.warning.clone(),
                    }
                }
            }
            ModelCategory::Video => {
                if cat.supported_locally {
                    RouteDecision {
                        target: RouteTarget::Local,
                        category: req.category,
                        model: cat.recommended.clone(),
                        installed_match: cat.installed_match.clone(),
                        needs_install: !cat.installed,
                        needs_confirmation: false,
                        reason: format!(
                            "Your {} can generate short local videos using {}.",
                            hw.tier_label,
                            cat.recommended
                                .as_ref()
                                .map(|m| m.name.as_str())
                                .unwrap_or("ComfyUI")
                        ),
                        warning: cat.warning.clone(),
                    }
                } else if req.free_cloud_available {
                    RouteDecision {
                        target: RouteTarget::FreeCloud,
                        category: req.category,
                        model: None,
                        installed_match: None,
                        needs_install: false,
                        needs_confirmation: false,
                        reason: "Local video generation needs at least 8 GB VRAM and 16 GB RAM, so OSminiAI chose free cloud AI for this non-private job.".to_string(),
                        warning: None,
                    }
                } else if req.paid_cloud_available {
                    paid_or_approval(
                        req,
                        "Local video generation needs at least 8 GB VRAM and 16 GB RAM; routing to your approved paid cloud service.".to_string(),
                        "Local video generation needs at least 8 GB VRAM and 16 GB RAM, and only a paid cloud service is configured. Approve paid cloud charges to continue.".to_string(),
                    )
                } else {
                    RouteDecision {
                        target: RouteTarget::Local,
                        category: req.category,
                        model: None,
                        installed_match: None,
                        needs_install: false,
                        needs_confirmation: false,
                        reason: "Local video generation needs at least 8 GB VRAM and 16 GB RAM, and no online video service is configured.".to_string(),
                        warning: cat.warning.clone(),
                    }
                }
            }
        },
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomComfyWorkflow {
    pub name: String,
    pub category: ModelCategory,
    pub workflow_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_node_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_input_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub negative_node_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub negative_input_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed_node_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed_input_key: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LocalModelsPrefs {
    #[serde(default)]
    pub override_mode: RouteOverride,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comfyui_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub custom_workflows: Vec<CustomComfyWorkflow>,
    #[serde(
        default,
        skip_serializing_if = "crate::cloud_media::CloudMediaConfig::is_empty"
    )]
    pub cloud_media: crate::cloud_media::CloudMediaConfig,
}

pub fn load_prefs(home: &Path) -> LocalModelsPrefs {
    let path = home.join(PREFS_FILE_NAME);
    fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn save_prefs(home: &Path, prefs: &LocalModelsPrefs) -> std::io::Result<()> {
    fs::create_dir_all(home)?;
    let path = home.join(PREFS_FILE_NAME);
    let body = serde_json::to_string_pretty(prefs).unwrap_or_else(|_| "{}".to_string());
    fs::write(path, body)
}

// ---------------------------------------------------------------------------
// Loopback-validated Ollama endpoint & probing
// ---------------------------------------------------------------------------

pub(crate) fn validate_loopback_ollama_url(raw: &str) -> Result<String, (StatusCode, String)> {
    let trimmed = raw.trim().trim_end_matches('/');
    let url = reqwest::Url::parse(trimmed).map_err(|_| {
        (
            StatusCode::BAD_REQUEST,
            "Ollama address must be a valid local loopback URL.".to_string(),
        )
    })?;
    let is_loopback_host = matches!(
        url.host_str(),
        Some("127.0.0.1" | "localhost" | "[::1]" | "::1")
    );
    if !is_loopback_host
        || !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err((
            StatusCode::BAD_REQUEST,
            "Ollama address must stay on this PC (127.0.0.1, localhost, or [::1]).".to_string(),
        ));
    }
    Ok(trimmed.to_string())
}

/// Resolve OSminiAI's configured/managed Ollama address from `LocalAiConfig`,
/// validated to loopback-only, falling back to `http://127.0.0.1:11434`.
pub(crate) fn configured_ollama_base(home: &Path) -> String {
    let cfg = LocalAiConfig::load(home);
    validate_loopback_ollama_url(&cfg.endpoint).unwrap_or_else(|_| DEFAULT_OLLAMA_URL.to_string())
}

pub(crate) async fn probe_ollama_tags(ollama_base: &str) -> (bool, Vec<String>) {
    probe_ollama_tags_timeout(ollama_base, Duration::from_secs(2)).await
}

async fn probe_ollama_tags_timeout(ollama_base: &str, timeout: Duration) -> (bool, Vec<String>) {
    let Ok(base) = validate_loopback_ollama_url(ollama_base) else {
        return (false, Vec::new());
    };
    let Ok(client) = reqwest::Client::builder()
        .no_proxy()
        .timeout(timeout)
        .build()
    else {
        return (false, Vec::new());
    };
    let url = format!("{base}/api/tags");
    let Ok(resp) = client.get(url).send().await else {
        return (false, Vec::new());
    };
    if !resp.status().is_success() {
        return (false, Vec::new());
    }
    let body: serde_json::Value = resp.json().await.unwrap_or_default();
    let models = body["models"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| m["name"].as_str().map(ToString::to_string))
        .collect();
    (true, models)
}

// ---------------------------------------------------------------------------
// Managed background Ollama pull job registry
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstallRequest {
    pub model_id: String,
    #[serde(default)]
    pub approved: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstallJobStatus {
    pub job_id: String,
    pub model_id: String,
    pub model_name: String,
    pub status: String,
    pub phase: String,
    pub completed_bytes: u64,
    pub total_bytes: u64,
    pub percent: Option<u8>,
    pub message: String,
    pub error: Option<String>,
}

impl InstallJobStatus {
    fn idle() -> Self {
        Self {
            job_id: String::new(),
            model_id: String::new(),
            model_name: String::new(),
            status: "idle".to_string(),
            phase: String::new(),
            completed_bytes: 0,
            total_bytes: 0,
            percent: None,
            message: "No model download is running.".to_string(),
            error: None,
        }
    }
}

fn is_active_job_status(status: &str) -> bool {
    matches!(status, "starting" | "downloading" | "verifying")
}

struct ActivePull {
    job_id: String,
    cancel_tx: tokio::sync::watch::Sender<bool>,
    abort_handle: tokio::task::AbortHandle,
}

struct InstallRegistryInner {
    status: InstallJobStatus,
    active: Option<ActivePull>,
}

pub(crate) struct InstallRegistry {
    inner: Mutex<InstallRegistryInner>,
}

impl InstallRegistry {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(InstallRegistryInner {
                status: InstallJobStatus::idle(),
                active: None,
            }),
        })
    }

    pub(crate) fn status(&self) -> InstallJobStatus {
        self.inner.lock().status.clone()
    }

    pub(crate) fn cancel(&self) -> (bool, InstallJobStatus) {
        let mut inner = self.inner.lock();
        if let Some(active) = inner.active.take() {
            let _ = active.cancel_tx.send(true);
            active.abort_handle.abort();
            if inner.status.job_id == active.job_id && is_active_job_status(&inner.status.status) {
                inner.status.status = "cancelled".to_string();
                inner.status.phase = "cancelled".to_string();
                inner.status.message = format!("Cancelled download of {}.", inner.status.model_name);
                inner.status.error = None;
            }
            return (true, inner.status.clone());
        }
        (false, inner.status.clone())
    }

    fn update_progress(
        &self,
        job_id: &str,
        status: &str,
        phase: &str,
        completed_bytes: Option<u64>,
        total_bytes: Option<u64>,
        message: String,
    ) {
        let mut inner = self.inner.lock();
        if inner.status.job_id != job_id || inner.status.status == "cancelled" {
            return;
        }
        inner.status.status = status.to_string();
        inner.status.phase = phase.to_string();
        if let Some(c) = completed_bytes {
            inner.status.completed_bytes = c;
        }
        if let Some(t) = total_bytes {
            inner.status.total_bytes = t;
        }
        if inner.status.total_bytes > 0 {
            let pct = ((inner.status.completed_bytes as f64 / inner.status.total_bytes as f64)
                * 100.0)
                .clamp(0.0, 100.0)
                .round() as u8;
            inner.status.percent = Some(pct);
        }
        inner.status.message = message;
    }

    fn finish_ok(&self, job_id: &str, model: &CatalogModel) {
        let mut inner = self.inner.lock();
        if inner.active.as_ref().is_some_and(|a| a.job_id == job_id) {
            inner.active = None;
        }
        if inner.status.job_id != job_id || inner.status.status == "cancelled" {
            return;
        }
        if inner.status.total_bytes > 0 {
            inner.status.completed_bytes = inner.status.total_bytes;
        }
        inner.status.status = "installed".to_string();
        inner.status.phase = "installed".to_string();
        inner.status.percent = Some(100);
        inner.status.error = None;
        inner.status.message = match model.runtime {
            ModelRuntime::Ollama => {
                let ctx = model.recommended_ctx.unwrap_or(16384);
                format!(
                    "Installed {} into Ollama (recommended settings: {} context, Q8 KV cache, 5m keep-alive).",
                    model.name, ctx
                )
            }
            ModelRuntime::Comfyui => {
                let n = model.files.len();
                format!(
                    "Installed {} ({} verified file{}) into ComfyUI.",
                    model.name,
                    n,
                    if n == 1 { "" } else { "s" }
                )
            }
        };
    }

    fn finish_err(&self, job_id: &str, err: String) {
        let mut inner = self.inner.lock();
        if inner.active.as_ref().is_some_and(|a| a.job_id == job_id) {
            inner.active = None;
        }
        if inner.status.job_id != job_id || inner.status.status == "cancelled" {
            return;
        }
        inner.status.status = "failed".to_string();
        inner.status.phase = "failed".to_string();
        inner.status.message = err.clone();
        inner.status.error = Some(err);
    }
}

static INSTALL_JOBS: LazyLock<Arc<InstallRegistry>> = LazyLock::new(InstallRegistry::new);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstallResponse {
    pub status: String,
    pub needs_approval: bool,
    pub model: CatalogModel,
    pub free_disk_gb: f64,
    pub enough_disk: bool,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job: Option<InstallJobStatus>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ollama_install_available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub setup_endpoint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub setup_payload: Option<serde_json::Value>,
}

/// Discover a local ComfyUI installation directory.
/// Checks saved `prefs.comfyui_dir` first, then `OSMINIAI_COMFYUI_DIR` and common
/// Windows/Unix installation directories (skipped during tests for CI isolation).
pub fn discover_comfyui_dir(home: &Path) -> Option<PathBuf> {
    if let Some(saved) = load_prefs(home).comfyui_dir {
        let trimmed = saved.trim();
        if !trimmed.is_empty() {
            let candidate = PathBuf::from(trimmed);
            if candidate.is_dir() {
                return Some(candidate);
            }
        }
    }
    let mut candidates = vec![home.join("tools").join("comfyui"), home.join("comfyui")];
    if !cfg!(test) {
        if let Some(env_dir) = std::env::var_os("OSMINIAI_COMFYUI_DIR") {
            if !env_dir.is_empty() {
                let candidate = PathBuf::from(env_dir);
                if candidate.is_dir() {
                    return Some(candidate);
                }
            }
        }
        #[cfg(windows)]
        {
            candidates.push(PathBuf::from(r"C:\AI\ComfyUI"));
            candidates.push(PathBuf::from(r"C:\AI\ComfyUI_windows_portable\ComfyUI"));
            if let Some(user_home) = std::env::var_os("USERPROFILE").filter(|h| !h.is_empty()) {
                let uh = PathBuf::from(user_home);
                candidates.push(uh.join("Documents").join("ComfyUI"));
                candidates.push(uh.join("ComfyUI"));
            }
        }
        #[cfg(not(windows))]
        {
            if let Some(user_home) = std::env::var_os("HOME").filter(|h| !h.is_empty()) {
                candidates.push(PathBuf::from(user_home).join("ComfyUI"));
            }
        }
    }
    candidates.into_iter().find(|p| p.is_dir())
}

fn comfyui_file_subfolder(file: &ModelFile) -> &'static str {
    if file.path.contains("diffusion_models/") {
        "diffusion_models"
    } else if file.path.contains("text_encoders/")
        || file.path.contains("clip_l")
        || file.path.contains("t5xxl")
    {
        "text_encoders"
    } else if file.path.contains("vae/") {
        "vae"
    } else {
        "checkpoints"
    }
}

/// Map a verified catalog `ModelFile` to its exact stock ComfyUI `models/` subfolder.
pub fn comfyui_file_target(comfyui_dir: &Path, file: &ModelFile) -> PathBuf {
    let file_name = Path::new(&file.name)
        .file_name()
        .or_else(|| Path::new(&file.path).file_name())
        .and_then(|s| s.to_str())
        .unwrap_or("model.safetensors");
    comfyui_dir
        .join("models")
        .join(comfyui_file_subfolder(file))
        .join(file_name)
}

#[derive(Debug, Default, Clone)]
pub struct ExtraModelPaths {
    dirs: HashMap<String, Vec<PathBuf>>,
}

impl ExtraModelPaths {
    pub fn dirs_for(&self, category: &str) -> &[PathBuf] {
        self.dirs.get(category).map(Vec::as_slice).unwrap_or(&[])
    }

    fn push(&mut self, category: &str, path: PathBuf) {
        let list = self.dirs.entry(category.to_string()).or_default();
        if !list.iter().any(|existing| existing == &path) {
            list.push(path);
        }
    }
}

fn canonical_extra_model_category(key: &str) -> Option<&'static str> {
    match key {
        "diffusion_models" | "unet" => Some("diffusion_models"),
        "text_encoders" | "clip" => Some("text_encoders"),
        "vae" => Some("vae"),
        "checkpoints" => Some("checkpoints"),
        _ => None,
    }
}

fn strip_yaml_inline_comment(line: &str) -> &str {
    let mut in_single = false;
    let mut in_double = false;
    let mut prev_ws = true;
    for (idx, ch) in line.char_indices() {
        match ch {
            '\'' if !in_double => {
                in_single = !in_single;
                prev_ws = false;
            }
            '"' if !in_single => {
                in_double = !in_double;
                prev_ws = false;
            }
            '#' if !in_single && !in_double && prev_ws => {
                return line[..idx].trim_end();
            }
            c => {
                prev_ws = c.is_whitespace();
            }
        }
    }
    line.trim_end()
}

fn clean_yaml_scalar(raw: &str) -> &str {
    let trimmed = raw.trim();
    if trimmed.len() >= 2
        && ((trimmed.starts_with('"') && trimmed.ends_with('"'))
            || (trimmed.starts_with('\'') && trimmed.ends_with('\'')))
    {
        &trimmed[1..trimmed.len() - 1]
    } else {
        trimmed
    }
}

fn resolve_extra_model_dir(comfyui_dir: &Path, base_path: Option<&Path>, raw: &str) -> Option<PathBuf> {
    let cleaned = clean_yaml_scalar(raw).trim();
    if cleaned.is_empty() {
        return None;
    }
    let path = PathBuf::from(cleaned);
    if path.is_absolute() {
        Some(path)
    } else if let Some(base) = base_path {
        Some(base.join(path))
    } else {
        Some(comfyui_dir.join(path))
    }
}

/// Lightweight line parser for ComfyUI's `extra_model_paths.yaml` supporting
/// `base_path`, `diffusion_models`, `unet`, `text_encoders`, `clip`, `vae`,
/// and `checkpoints` (single-line, YAML block scalar `|`/`>`, and `-` lists).
pub fn parse_extra_model_paths(comfyui_dir: &Path) -> ExtraModelPaths {
    let mut out = ExtraModelPaths::default();
    let yaml_path = comfyui_dir.join("extra_model_paths.yaml");
    let content = fs::read_to_string(&yaml_path)
        .or_else(|_| fs::read_to_string(comfyui_dir.join("extra_model_paths.yml")));
    let Ok(text) = content else {
        return out;
    };

    let mut current_base: Option<PathBuf> = None;
    let mut multiline_key: Option<(String, usize)> = None;

    for raw_line in text.lines() {
        let stripped = strip_yaml_inline_comment(raw_line);
        let trimmed_start = stripped.trim_start_matches([' ', '\t']);
        if trimmed_start.is_empty() || trimmed_start.starts_with('#') {
            continue;
        }
        let indent = raw_line
            .chars()
            .take_while(|c| *c == ' ' || *c == '\t')
            .map(|c| if c == '\t' { 2 } else { 1 })
            .sum::<usize>();

        if let Some((ref cat, key_indent)) = multiline_key {
            if indent > key_indent {
                let item = trimmed_start
                    .strip_prefix("- ")
                    .or_else(|| trimmed_start.strip_prefix("-\t"))
                    .unwrap_or(trimmed_start);
                if let Some(dir) = resolve_extra_model_dir(comfyui_dir, current_base.as_deref(), item) {
                    out.push(cat, dir);
                }
                continue;
            } else {
                multiline_key = None;
            }
        }

        if indent == 0 {
            current_base = None;
            continue;
        }

        let Some((raw_key, raw_val)) = trimmed_start.split_once(':') else {
            continue;
        };
        let key = clean_yaml_scalar(raw_key).to_ascii_lowercase();
        let val = raw_val.trim();
        if key == "base_path" {
            current_base = resolve_extra_model_dir(comfyui_dir, None, val);
            continue;
        }
        let Some(cat) = canonical_extra_model_category(&key) else {
            continue;
        };
        if val.is_empty() || matches!(val, "|" | "|-" | "|+" | ">" | ">-" | ">+") {
            multiline_key = Some((cat.to_string(), indent));
        } else if val.starts_with('[') && val.ends_with(']') {
            for item in val[1..val.len() - 1].split(',') {
                if let Some(dir) = resolve_extra_model_dir(comfyui_dir, current_base.as_deref(), item) {
                    out.push(cat, dir);
                }
            }
        } else if let Some(dir) = resolve_extra_model_dir(comfyui_dir, current_base.as_deref(), val) {
            out.push(cat, dir);
        }
    }
    out
}

fn comfyui_file_search_paths(
    comfyui_dir: &Path,
    extra: &ExtraModelPaths,
    file: &ModelFile,
) -> Vec<PathBuf> {
    let file_name = Path::new(&file.name)
        .file_name()
        .or_else(|| Path::new(&file.path).file_name())
        .and_then(|s| s.to_str())
        .unwrap_or("model.safetensors");
    let subfolder = comfyui_file_subfolder(file);
    let mut paths = vec![comfyui_dir.join("models").join(subfolder).join(file_name)];
    if subfolder == "diffusion_models" {
        paths.push(comfyui_dir.join("models").join("unet").join(file_name));
    } else if subfolder == "text_encoders" {
        paths.push(comfyui_dir.join("models").join("clip").join(file_name));
    }
    for dir in extra.dirs_for(subfolder) {
        paths.push(dir.join(file_name));
    }
    paths
}

pub fn comfyui_model_installed(comfyui_dir: &Path, model: &CatalogModel) -> bool {
    if model.runtime != ModelRuntime::Comfyui || model.files.is_empty() {
        return false;
    }
    let extra = parse_extra_model_paths(comfyui_dir);
    model.files.iter().all(|file| {
        comfyui_file_search_paths(comfyui_dir, &extra, file)
            .into_iter()
            .any(|p| {
                fs::metadata(p)
                    .map(|m| m.is_file() && m.len() > 0)
                    .unwrap_or(false)
            })
    })
}

fn part_path_for(dest: &Path) -> PathBuf {
    let mut os = dest.as_os_str().to_os_string();
    os.push(".part");
    PathBuf::from(os)
}

fn compute_file_sha256_blocking(path: &Path) -> std::io::Result<String> {
    use std::io::Read;
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

async fn replace_file_atomic(part_path: &Path, dest_path: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        if dest_path.exists() {
            let _ = tokio::fs::remove_file(dest_path).await;
        }
    }
    tokio::fs::rename(part_path, dest_path).await
}

fn comfyui_file_download_url(file: &ModelFile, base_url_override: Option<&str>) -> String {
    let base = base_url_override
        .unwrap_or("https://huggingface.co")
        .trim_end_matches('/');
    format!("{base}/{}/resolve/main/{}", file.repo, file.path)
}

/// Start a managed background multi-file ComfyUI download with skip-if-verified,
/// HTTP Range resume to `.part`, streaming progress, cancellation, and SHA256
/// verification before atomic rename into the target ComfyUI subfolder.
pub(crate) async fn install_comfyui_model_with(
    model: CatalogModel,
    comfyui_dir: PathBuf,
    base_url_override: Option<String>,
    registry: Arc<InstallRegistry>,
) -> Result<InstallResponse, (StatusCode, String)> {
    if model.runtime != ModelRuntime::Comfyui || model.files.is_empty() {
        return Err((
            StatusCode::BAD_REQUEST,
            format!("Model '{}' is not a multi-file ComfyUI model.", model.id),
        ));
    }

    let dir_for_disk = comfyui_dir.clone();
    let free_disk_mb = tokio::task::spawn_blocking(move || detect_free_disk_mb(&dir_for_disk))
        .await
        .unwrap_or(0);
    let free_disk_gb = ((free_disk_mb as f64 / 1024.0) * 10.0).round() / 10.0;
    let total_file_bytes: u64 = model.files.iter().map(|f| f.size_bytes).sum();
    let needed_mb = if total_file_bytes < 1024 * 1024 && base_url_override.is_some() {
        1
    } else {
        needed_disk_mb(model.download_gb)
    };
    let enough_disk = free_disk_mb == 0 || free_disk_mb >= needed_mb;
    if free_disk_mb > 0 && !enough_disk {
        return Err((
            StatusCode::BAD_REQUEST,
            format!(
                "Not enough free disk space on the ComfyUI drive to download {} ({:.1} GB download plus 2 GB headroom required; only {:.1} GB free).",
                model.name, model.download_gb, free_disk_gb
            ),
        ));
    }

    let initial_status = {
        let mut inner = registry.inner.lock();
        if is_active_job_status(&inner.status.status) {
            if inner.status.model_id == model.id {
                return Ok(InstallResponse {
                    status: inner.status.status.clone(),
                    needs_approval: false,
                    model,
                    free_disk_gb,
                    enough_disk,
                    message: inner.status.message.clone(),
                    job_id: Some(inner.status.job_id.clone()),
                    job: Some(inner.status.clone()),
                    ollama_install_available: false,
                    setup_endpoint: None,
                    setup_payload: None,
                });
            }
            return Err((
                StatusCode::CONFLICT,
                format!(
                    "Already downloading {}. Cancel that download or wait for it to finish before starting another.",
                    inner.status.model_name
                ),
            ));
        }

        let job_id = format!("comfy-{}", &uuid::Uuid::new_v4().to_string()[..8]);
        let status = InstallJobStatus {
            job_id: job_id.clone(),
            model_id: model.id.clone(),
            model_name: model.name.clone(),
            status: "starting".to_string(),
            phase: "starting".to_string(),
            completed_bytes: 0,
            total_bytes: total_file_bytes,
            percent: Some(0),
            message: format!("Starting ComfyUI download of {}…", model.name),
            error: None,
        };
        inner.status = status.clone();

        let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
        let reg_bg = Arc::clone(&registry);
        let job_id_bg = job_id.clone();
        let model_bg = model.clone();
        let handle = tokio::spawn(async move {
            run_comfyui_download(
                reg_bg,
                job_id_bg,
                model_bg,
                comfyui_dir,
                base_url_override,
                cancel_rx,
            )
            .await;
        });
        inner.active = Some(ActivePull {
            job_id,
            cancel_tx,
            abort_handle: handle.abort_handle(),
        });
        status
    };

    Ok(InstallResponse {
        status: initial_status.status.clone(),
        needs_approval: false,
        model,
        free_disk_gb,
        enough_disk,
        message: initial_status.message.clone(),
        job_id: Some(initial_status.job_id.clone()),
        job: Some(initial_status),
        ollama_install_available: false,
        setup_endpoint: None,
        setup_payload: None,
    })
}

async fn run_comfyui_download(
    registry: Arc<InstallRegistry>,
    job_id: String,
    model: CatalogModel,
    comfyui_dir: PathBuf,
    base_url_override: Option<String>,
    mut cancel_rx: tokio::sync::watch::Receiver<bool>,
) {
    use tokio::io::AsyncWriteExt;

    let mut builder = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(20))
        .read_timeout(Duration::from_secs(120))
        .user_agent("osminiai/1.0");
    if base_url_override.is_some() {
        builder = builder.no_proxy();
    }
    let client = match builder.build() {
        Ok(c) => c,
        Err(e) => {
            registry.finish_err(
                &job_id,
                format!("Could not prepare ComfyUI download client: {e}"),
            );
            return;
        }
    };

    let total_bytes: u64 = model.files.iter().map(|f| f.size_bytes).sum();
    let file_count = model.files.len();
    let mut completed_before_current: u64 = 0;

    for (idx, file) in model.files.iter().enumerate() {
        if *cancel_rx.borrow() {
            return;
        }
        let file_num = idx + 1;
        let dest = comfyui_file_target(&comfyui_dir, file);
        if let Some(parent) = dest.parent() {
            if let Err(e) = tokio::fs::create_dir_all(parent).await {
                registry.finish_err(
                    &job_id,
                    format!(
                        "Could not create ComfyUI folder '{}': {e}",
                        parent.display()
                    ),
                );
                return;
            }
        }

        // 1. Skip already-present file if its SHA256 matches.
        if dest.is_file() {
            let check_phase = format!(
                "Checking existing {} ({}/{})",
                file.name, file_num, file_count
            );
            registry.update_progress(
                &job_id,
                "verifying",
                &check_phase,
                Some(completed_before_current),
                Some(total_bytes),
                check_phase.clone(),
            );
            let dest_for_hash = dest.clone();
            let hash_res =
                tokio::task::spawn_blocking(move || compute_file_sha256_blocking(&dest_for_hash))
                    .await;
            if *cancel_rx.borrow() {
                return;
            }
            if let Ok(Ok(actual_sha)) = hash_res {
                if actual_sha.eq_ignore_ascii_case(&file.sha256) {
                    completed_before_current =
                        completed_before_current.saturating_add(file.size_bytes);
                    let skip_phase = format!(
                        "Verified existing {} ({}/{})",
                        file.name, file_num, file_count
                    );
                    registry.update_progress(
                        &job_id,
                        "downloading",
                        &skip_phase,
                        Some(completed_before_current),
                        Some(total_bytes),
                        skip_phase.clone(),
                    );
                    continue;
                }
            }
        }

        // 2. Download to `<dest>.part` with HTTP Range resume.
        let part_path = part_path_for(&dest);
        let mut existing_part_len = tokio::fs::metadata(&part_path)
            .await
            .map(|m| m.len())
            .unwrap_or(0);
        if file.size_bytes > 0 && existing_part_len > file.size_bytes {
            let _ = tokio::fs::remove_file(&part_path).await;
            existing_part_len = 0;
        }

        let url = comfyui_file_download_url(file, base_url_override.as_deref());
        let phase = format!("Downloading {} ({}/{})", file.name, file_num, file_count);
        registry.update_progress(
            &job_id,
            "downloading",
            &phase,
            Some(completed_before_current.saturating_add(existing_part_len)),
            Some(total_bytes),
            phase.clone(),
        );

        let mut req_builder = client.get(&url);
        if existing_part_len > 0 {
            req_builder = req_builder.header(
                reqwest::header::RANGE,
                format!("bytes={existing_part_len}-"),
            );
        }

        let mut resp = tokio::select! {
            _ = cancel_rx.changed() => {
                return;
            }
            res = req_builder.send() => match res {
                Ok(r) => r,
                Err(e) => {
                    registry.finish_err(
                        &job_id,
                        format!("Could not download {}: {e}", file.name),
                    );
                    return;
                }
            }
        };

        // If server answers 416 Range Not Satisfiable, clear stale .part and restart cleanly.
        if resp.status() == StatusCode::RANGE_NOT_SATISFIABLE && existing_part_len > 0 {
            let _ = tokio::fs::remove_file(&part_path).await;
            existing_part_len = 0;
            resp = tokio::select! {
                _ = cancel_rx.changed() => {
                    return;
                }
                res = client.get(&url).send() => match res {
                    Ok(r) => r,
                    Err(e) => {
                        registry.finish_err(
                            &job_id,
                            format!("Could not download {}: {e}", file.name),
                        );
                        return;
                    }
                }
            };
        }

        let status = resp.status();
        let (mut out_file, mut file_written) =
            if status == StatusCode::PARTIAL_CONTENT && existing_part_len > 0 {
                match tokio::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&part_path)
                    .await
                {
                    Ok(f) => (f, existing_part_len),
                    Err(e) => {
                        registry.finish_err(
                            &job_id,
                            format!("Could not open {} for resume: {e}", part_path.display()),
                        );
                        return;
                    }
                }
            } else if status == StatusCode::OK {
                match tokio::fs::OpenOptions::new()
                    .create(true)
                    .write(true)
                    .truncate(true)
                    .open(&part_path)
                    .await
                {
                    Ok(f) => (f, 0u64),
                    Err(e) => {
                        registry.finish_err(
                            &job_id,
                            format!("Could not create {}: {e}", part_path.display()),
                        );
                        return;
                    }
                }
            } else {
                registry.finish_err(
                    &job_id,
                    format!(
                        "Download server returned HTTP {} for {}.",
                        status.as_u16(),
                        file.name
                    ),
                );
                return;
            };

        loop {
            if *cancel_rx.borrow() {
                return;
            }
            let next_chunk = tokio::select! {
                _ = cancel_rx.changed() => {
                    return;
                }
                chunk = resp.chunk() => chunk,
            };
            match next_chunk {
                Ok(Some(bytes)) => {
                    if let Err(e) = out_file.write_all(&bytes).await {
                        registry.finish_err(
                            &job_id,
                            format!("Could not write {} to disk: {e}", file.name),
                        );
                        return;
                    }
                    file_written = file_written.saturating_add(bytes.len() as u64);
                    let overall = completed_before_current.saturating_add(file_written);
                    let msg = if total_bytes > 0 {
                        let pct = ((overall as f64 / total_bytes as f64) * 100.0)
                            .clamp(0.0, 100.0)
                            .round() as u8;
                        format!("{phase} ({pct}%)")
                    } else {
                        phase.clone()
                    };
                    registry.update_progress(
                        &job_id,
                        "downloading",
                        &phase,
                        Some(overall),
                        Some(total_bytes),
                        msg,
                    );
                }
                Ok(None) => break,
                Err(e) => {
                    registry.finish_err(
                        &job_id,
                        format!("Download of {} was interrupted: {e}", file.name),
                    );
                    return;
                }
            }
        }

        if let Err(e) = out_file.flush().await {
            registry.finish_err(
                &job_id,
                format!("Could not flush {} to disk: {e}", file.name),
            );
            return;
        }
        drop(out_file);

        // 3. Verify SHA256 over the final `.part` file before atomic rename.
        let verify_phase = format!("Verifying {} ({}/{})", file.name, file_num, file_count);
        registry.update_progress(
            &job_id,
            "verifying",
            &verify_phase,
            Some(completed_before_current.saturating_add(file_written)),
            Some(total_bytes),
            verify_phase.clone(),
        );
        let part_for_hash = part_path.clone();
        let actual_sha = match tokio::task::spawn_blocking(move || {
            compute_file_sha256_blocking(&part_for_hash)
        })
        .await
        {
            Ok(Ok(sha)) => sha,
            Ok(Err(e)) => {
                registry.finish_err(
                    &job_id,
                    format!("Could not verify SHA256 for {}: {e}", file.name),
                );
                return;
            }
            Err(e) => {
                registry.finish_err(
                    &job_id,
                    format!("SHA256 verification task failed for {}: {e}", file.name),
                );
                return;
            }
        };

        if *cancel_rx.borrow() {
            return;
        }

        if !actual_sha.eq_ignore_ascii_case(&file.sha256) {
            registry.finish_err(
                &job_id,
                format!(
                    "SHA256 integrity mismatch for {}: expected {}, got {}. The unverified file was NOT installed.",
                    file.name, file.sha256, actual_sha
                ),
            );
            return;
        }

        if let Err(e) = replace_file_atomic(&part_path, &dest).await {
            registry.finish_err(
                &job_id,
                format!(
                    "Verified {}, but could not move it into {}: {e}",
                    file.name,
                    dest.display()
                ),
            );
            return;
        }

        completed_before_current =
            completed_before_current.saturating_add(file.size_bytes.max(file_written));
    }

    registry.finish_ok(&job_id, &model);
}

pub async fn install_model(
    home: &Path,
    req: InstallRequest,
) -> Result<InstallResponse, (StatusCode, String)> {
    let Some(model) = find_model(req.model_id.trim()) else {
        return Err((
            StatusCode::BAD_REQUEST,
            format!(
                "Unknown model ID '{}'. Choose a model from the verified catalog.",
                req.model_id
            ),
        ));
    };

    if model.runtime == ModelRuntime::Comfyui {
        let home_buf = home.to_path_buf();
        let (comfy_dir, free_disk_mb) = tokio::task::spawn_blocking(move || {
            let dir = discover_comfyui_dir(&home_buf);
            let disk_path = dir.clone().unwrap_or(home_buf);
            let mb = detect_free_disk_mb(&disk_path);
            (dir, mb)
        })
        .await
        .unwrap_or((None, 0));

        let free_disk_gb = ((free_disk_mb as f64 / 1024.0) * 10.0).round() / 10.0;
        let needed_mb = needed_disk_mb(model.download_gb);
        let enough_disk = free_disk_mb > 0 && free_disk_mb >= needed_mb;

        if !req.approved {
            let count = model.files.len();
            let message = format!(
                "Download {} ({} file{}, {:.1} GB total) into ComfyUI on this PC?",
                model.name,
                count,
                if count == 1 { "" } else { "s" },
                model.download_gb
            );
            return Ok(InstallResponse {
                status: "needs_approval".to_string(),
                needs_approval: true,
                model,
                free_disk_gb,
                enough_disk,
                message,
                job_id: None,
                job: None,
                ollama_install_available: false,
                setup_endpoint: None,
                setup_payload: None,
            });
        }

        let Some(comfyui_dir) = comfy_dir else {
            return Ok(InstallResponse {
                status: "comfyui_missing".to_string(),
                needs_approval: false,
                model,
                free_disk_gb,
                enough_disk: free_disk_mb == 0 || enough_disk,
                message: "ComfyUI was not found on this PC. Set up ComfyUI using OSminiAI's Free AI Stack setup guide (free-ai-stack), or set OSMINIAI_COMFYUI_DIR if ComfyUI is installed elsewhere, then try again.".to_string(),
                job_id: None,
                job: None,
                ollama_install_available: false,
                setup_endpoint: None,
                setup_payload: None,
            });
        };

        return install_comfyui_model_with(model, comfyui_dir, None, Arc::clone(&INSTALL_JOBS))
            .await;
    }

    let home_buf = home.to_path_buf();
    let hw = tokio::task::spawn_blocking(move || detect_hardware(&home_buf))
        .await
        .unwrap_or_else(|_| HardwareProfile::from_specs(None, "none", 0, 0, 0));
    let ollama_base = configured_ollama_base(home);
    install_model_with(req, &hw, &ollama_base).await
}

pub(crate) async fn install_model_with(
    req: InstallRequest,
    hw: &HardwareProfile,
    ollama_base: &str,
) -> Result<InstallResponse, (StatusCode, String)> {
    install_model_with_registry(Arc::clone(&INSTALL_JOBS), req, hw, ollama_base).await
}

pub(crate) async fn install_model_with_registry(
    registry: Arc<InstallRegistry>,
    req: InstallRequest,
    hw: &HardwareProfile,
    ollama_base: &str,
) -> Result<InstallResponse, (StatusCode, String)> {
    let validated_base = validate_loopback_ollama_url(ollama_base)?;

    let Some(model) = find_model(req.model_id.trim()) else {
        return Err((
            StatusCode::BAD_REQUEST,
            format!(
                "Unknown model ID '{}'. Choose a model from the verified catalog.",
                req.model_id
            ),
        ));
    };

    if model.runtime != ModelRuntime::Ollama {
        return Err((
            StatusCode::BAD_REQUEST,
            "One-click install currently supports Ollama coding models; ComfyUI image/video installer is coming next.".to_string(),
        ));
    }

    let free_disk_gb = ((hw.free_disk_mb as f64 / 1024.0) * 10.0).round() / 10.0;
    let needed_mb = needed_disk_mb(model.download_gb);
    let enough_disk = hw.free_disk_mb > 0 && hw.free_disk_mb >= needed_mb;

    if !req.approved {
        let message = format!("Download {} into Ollama on this PC?", model.name);
        return Ok(InstallResponse {
            status: "needs_approval".to_string(),
            needs_approval: true,
            model,
            free_disk_gb,
            enough_disk,
            message,
            job_id: None,
            job: None,
            ollama_install_available: false,
            setup_endpoint: None,
            setup_payload: None,
        });
    }

    if hw.free_disk_mb > 0 && !enough_disk {
        return Err((
            StatusCode::BAD_REQUEST,
            format!(
                "Not enough free disk space to download {} ({:.1} GB download plus 2 GB headroom required; only {:.1} GB free).",
                model.name, model.download_gb, free_disk_gb
            ),
        ));
    }

    // Reject duplicate pull for a different model, or return active job if same model.
    {
        let inner = registry.inner.lock();
        if is_active_job_status(&inner.status.status) {
            if inner.status.model_id == model.id {
                return Ok(InstallResponse {
                    status: inner.status.status.clone(),
                    needs_approval: false,
                    model,
                    free_disk_gb,
                    enough_disk: hw.free_disk_mb == 0 || enough_disk,
                    message: inner.status.message.clone(),
                    job_id: Some(inner.status.job_id.clone()),
                    job: Some(inner.status.clone()),
                    ollama_install_available: false,
                    setup_endpoint: None,
                    setup_payload: None,
                });
            }
            return Err((
                StatusCode::CONFLICT,
                format!(
                    "Already downloading {}. Cancel that download or wait for it to finish before starting another.",
                    inner.status.model_name
                ),
            ));
        }
    }

    // Probe Ollama first (2s timeout) so missing/stopped Ollama returns a clean guided response.
    let (ollama_up, _) = probe_ollama_tags_timeout(&validated_base, Duration::from_secs(2)).await;
    if !ollama_up {
        return Ok(InstallResponse {
            status: "ollama_missing".to_string(),
            needs_approval: false,
            model,
            free_disk_gb,
            enough_disk: hw.free_disk_mb == 0 || enough_disk,
            message: "Ollama is not running on this PC. You can install Ollama through OSminiAI's Tools installer or open the Ollama app, then try again.".to_string(),
            job_id: None,
            job: None,
            ollama_install_available: true,
            setup_endpoint: Some("/v1/tools/install".to_string()),
            setup_payload: Some(json!({ "name": "ollama" })),
        });
    }

    // Acquire lock again, re-check duplicate race, and spawn background streaming pull.
    let initial_status = {
        let mut inner = registry.inner.lock();
        if is_active_job_status(&inner.status.status) {
            if inner.status.model_id == model.id {
                return Ok(InstallResponse {
                    status: inner.status.status.clone(),
                    needs_approval: false,
                    model,
                    free_disk_gb,
                    enough_disk: hw.free_disk_mb == 0 || enough_disk,
                    message: inner.status.message.clone(),
                    job_id: Some(inner.status.job_id.clone()),
                    job: Some(inner.status.clone()),
                    ollama_install_available: false,
                    setup_endpoint: None,
                    setup_payload: None,
                });
            }
            return Err((
                StatusCode::CONFLICT,
                format!(
                    "Already downloading {}. Cancel that download or wait for it to finish before starting another.",
                    inner.status.model_name
                ),
            ));
        }

        let job_id = format!("pull-{}", &uuid::Uuid::new_v4().to_string()[..8]);
        let status = InstallJobStatus {
            job_id: job_id.clone(),
            model_id: model.id.clone(),
            model_name: model.name.clone(),
            status: "starting".to_string(),
            phase: "starting".to_string(),
            completed_bytes: 0,
            total_bytes: 0,
            percent: Some(0),
            message: format!("Starting download of {} in Ollama…", model.name),
            error: None,
        };
        inner.status = status.clone();

        let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
        let reg_bg = Arc::clone(&registry);
        let job_id_bg = job_id.clone();
        let model_bg = model.clone();
        let base_bg = validated_base.clone();
        let handle = tokio::spawn(async move {
            run_streaming_pull(reg_bg, job_id_bg, model_bg, base_bg, cancel_rx).await;
        });
        inner.active = Some(ActivePull {
            job_id,
            cancel_tx,
            abort_handle: handle.abort_handle(),
        });
        status
    };

    Ok(InstallResponse {
        status: initial_status.status.clone(),
        needs_approval: false,
        model,
        free_disk_gb,
        enough_disk: hw.free_disk_mb == 0 || enough_disk,
        message: initial_status.message.clone(),
        job_id: Some(initial_status.job_id.clone()),
        job: Some(initial_status),
        ollama_install_available: false,
        setup_endpoint: None,
        setup_payload: None,
    })
}

fn process_pull_ndjson_line(
    registry: &InstallRegistry,
    job_id: &str,
    model_name: &str,
    line: &[u8],
) -> Result<bool, String> {
    let text = String::from_utf8_lossy(line);
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(false);
    }
    let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) else {
        return Ok(false);
    };
    if let Some(err) = val.get("error").and_then(|v| v.as_str()) {
        if !err.trim().is_empty() {
            return Err(format!(
                "Ollama reported an error while downloading {model_name}: {err}"
            ));
        }
    }
    let phase = val
        .get("status")
        .and_then(|v| v.as_str())
        .unwrap_or("downloading");
    let completed = val.get("completed").and_then(|v| v.as_u64());
    let total = val.get("total").and_then(|v| v.as_u64());

    if phase.eq_ignore_ascii_case("success") {
        return Ok(true);
    }

    let job_status = if phase.to_ascii_lowercase().contains("verify")
        || phase.to_ascii_lowercase().contains("writing")
    {
        "verifying"
    } else {
        "downloading"
    };

    let msg = match (completed, total) {
        (Some(c), Some(t)) if t > 0 => {
            let pct = ((c as f64 / t as f64) * 100.0).clamp(0.0, 100.0).round() as u8;
            format!("Downloading {model_name}: {phase} ({pct}%)")
        }
        _ => format!("Downloading {model_name}: {phase}"),
    };
    registry.update_progress(job_id, job_status, phase, completed, total, msg);
    Ok(false)
}

async fn run_streaming_pull(
    registry: Arc<InstallRegistry>,
    job_id: String,
    model: CatalogModel,
    ollama_base: String,
    mut cancel_rx: tokio::sync::watch::Receiver<bool>,
) {
    let client = match reqwest::Client::builder()
        .no_proxy()
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(120))
        .build()
    {
        Ok(c) => c,
        Err(e) => {
            registry.finish_err(
                &job_id,
                format!("Could not prepare local download client: {e}"),
            );
            return;
        }
    };

    let pull_url = format!("{ollama_base}/api/pull");
    let send_fut = client
        .post(&pull_url)
        .json(&json!({
            "name": model.install_ref,
            "stream": true,
        }))
        .send();

    let mut resp = tokio::select! {
        _ = cancel_rx.changed() => {
            return;
        }
        res = send_fut => match res {
            Ok(r) => r,
            Err(e) => {
                registry.finish_err(
                    &job_id,
                    format!(
                        "Could not reach Ollama at {ollama_base}. Make sure the Ollama app is running, then try again. ({e})"
                    ),
                );
                return;
            }
        }
    };

    let status = resp.status();
    if !status.is_success() {
        let preview = resp.text().await.unwrap_or_default();
        let trimmed = preview.trim();
        registry.finish_err(
            &job_id,
            format!(
                "Ollama could not download {} (HTTP {}){}",
                model.name,
                status.as_u16(),
                if trimmed.is_empty() {
                    String::new()
                } else {
                    format!(": {trimmed}")
                }
            ),
        );
        return;
    }

    let mut buf = Vec::<u8>::new();
    let mut saw_success = false;
    loop {
        if *cancel_rx.borrow() {
            return;
        }
        let next_chunk = tokio::select! {
            _ = cancel_rx.changed() => {
                return;
            }
            chunk = resp.chunk() => chunk,
        };
        match next_chunk {
            Ok(Some(bytes)) => {
                buf.extend_from_slice(&bytes);
                while let Some(pos) = buf.iter().position(|&b| b == b'\n') {
                    let line: Vec<u8> = buf.drain(..=pos).collect();
                    match process_pull_ndjson_line(&registry, &job_id, &model.name, &line) {
                        Ok(done) => {
                            if done {
                                saw_success = true;
                            }
                        }
                        Err(err) => {
                            registry.finish_err(&job_id, err);
                            return;
                        }
                    }
                }
            }
            Ok(None) => break,
            Err(e) => {
                registry.finish_err(
                    &job_id,
                    format!(
                        "Download of {} was interrupted while reading from Ollama: {e}",
                        model.name
                    ),
                );
                return;
            }
        }
    }

    if !buf.is_empty() {
        match process_pull_ndjson_line(&registry, &job_id, &model.name, &buf) {
            Ok(done) => {
                if done {
                    saw_success = true;
                }
            }
            Err(err) => {
                registry.finish_err(&job_id, err);
                return;
            }
        }
    }

    let _ = saw_success;
    registry.finish_ok(&job_id, &model);
}

// ---------------------------------------------------------------------------
// Stock ComfyUI workflow builders, Ollama VRAM unload, and media generation
// ---------------------------------------------------------------------------

/// Build a stock ComfyUI API prompt graph for local text-to-image generation
/// (no custom nodes required).
pub fn build_text_to_image_workflow(
    model_id: &str,
    prompt: &str,
    negative_prompt: &str,
    width: u32,
    height: u32,
    steps: u32,
    seed: u64,
) -> serde_json::Value {
    let w = if width == 0 { 1024 } else { width };
    let h = if height == 0 { 1024 } else { height };
    match model_id {
        "image-flux1-schnell-fp8" => {
            let s = if steps == 0 { 4 } else { steps };
            json!({
                "1": {
                    "class_type": "CheckpointLoaderSimple",
                    "inputs": {
                        "ckpt_name": "flux1-schnell-fp8.safetensors"
                    }
                },
                "2": {
                    "class_type": "CLIPTextEncode",
                    "inputs": {
                        "text": prompt,
                        "clip": ["1", 1]
                    }
                },
                "3": {
                    "class_type": "CLIPTextEncode",
                    "inputs": {
                        "text": negative_prompt,
                        "clip": ["1", 1]
                    }
                },
                "4": {
                    "class_type": "EmptySD3LatentImage",
                    "inputs": {
                        "width": w,
                        "height": h,
                        "batch_size": 1
                    }
                },
                "5": {
                    "class_type": "KSampler",
                    "inputs": {
                        "model": ["1", 0],
                        "seed": seed,
                        "steps": s,
                        "cfg": 1.0,
                        "sampler_name": "euler",
                        "scheduler": "simple",
                        "positive": ["2", 0],
                        "negative": ["3", 0],
                        "latent_image": ["4", 0],
                        "denoise": 1.0
                    }
                },
                "6": {
                    "class_type": "VAEDecode",
                    "inputs": {
                        "samples": ["5", 0],
                        "vae": ["1", 2]
                    }
                },
                "7": {
                    "class_type": "SaveImage",
                    "inputs": {
                        "images": ["6", 0],
                        "filename_prefix": "osminiai_flux1_schnell"
                    }
                }
            })
        }
        "image-flux1-schnell-full" => {
            let s = if steps == 0 { 4 } else { steps };
            json!({
                "1": {
                    "class_type": "CheckpointLoaderSimple",
                    "inputs": {
                        "ckpt_name": "flux1-schnell.safetensors"
                    }
                },
                "2": {
                    "class_type": "DualCLIPLoader",
                    "inputs": {
                        "clip_name1": "t5xxl_fp8_e4m3fn.safetensors",
                        "clip_name2": "clip_l.safetensors",
                        "type": "flux"
                    }
                },
                "3": {
                    "class_type": "CLIPTextEncode",
                    "inputs": {
                        "text": prompt,
                        "clip": ["2", 0]
                    }
                },
                "4": {
                    "class_type": "CLIPTextEncode",
                    "inputs": {
                        "text": negative_prompt,
                        "clip": ["2", 0]
                    }
                },
                "5": {
                    "class_type": "EmptySD3LatentImage",
                    "inputs": {
                        "width": w,
                        "height": h,
                        "batch_size": 1
                    }
                },
                "6": {
                    "class_type": "KSampler",
                    "inputs": {
                        "model": ["1", 0],
                        "seed": seed,
                        "steps": s,
                        "cfg": 1.0,
                        "sampler_name": "euler",
                        "scheduler": "simple",
                        "positive": ["3", 0],
                        "negative": ["4", 0],
                        "latent_image": ["5", 0],
                        "denoise": 1.0
                    }
                },
                "7": {
                    "class_type": "VAEDecode",
                    "inputs": {
                        "samples": ["6", 0],
                        "vae": ["1", 2]
                    }
                },
                "8": {
                    "class_type": "SaveImage",
                    "inputs": {
                        "images": ["7", 0],
                        "filename_prefix": "osminiai_flux1_schnell_full"
                    }
                }
            })
        }
        _ => {
            let s = if steps == 0 { 8 } else { steps };
            let negative_node = if negative_prompt.trim().is_empty() {
                json!({
                    "class_type": "ConditioningZeroOut",
                    "inputs": {
                        "conditioning": ["4", 0]
                    }
                })
            } else {
                json!({
                    "class_type": "CLIPTextEncode",
                    "inputs": {
                        "text": negative_prompt,
                        "clip": ["2", 0]
                    }
                })
            };
            json!({
                "1": {
                    "class_type": "UNETLoader",
                    "inputs": {
                        "unet_name": "z_image_turbo_int8_convrot.safetensors",
                        "weight_dtype": "default"
                    }
                },
                "10": {
                    "class_type": "ModelSamplingAuraFlow",
                    "inputs": {
                        "model": ["1", 0],
                        "shift": 3
                    }
                },
                "2": {
                    "class_type": "CLIPLoader",
                    "inputs": {
                        "clip_name": "qwen_3_4b_fp8_mixed.safetensors",
                        "type": "lumina2"
                    }
                },
                "3": {
                    "class_type": "VAELoader",
                    "inputs": {
                        "vae_name": "ae.safetensors"
                    }
                },
                "4": {
                    "class_type": "CLIPTextEncode",
                    "inputs": {
                        "text": prompt,
                        "clip": ["2", 0]
                    }
                },
                "5": negative_node,
                "6": {
                    "class_type": "EmptySD3LatentImage",
                    "inputs": {
                        "width": w,
                        "height": h,
                        "batch_size": 1
                    }
                },
                "7": {
                    "class_type": "KSampler",
                    "inputs": {
                        "model": ["10", 0],
                        "seed": seed,
                        "steps": s,
                        "cfg": 1.0,
                        "sampler_name": "res_multistep",
                        "scheduler": "simple",
                        "positive": ["4", 0],
                        "negative": ["5", 0],
                        "latent_image": ["6", 0],
                        "denoise": 1.0
                    }
                },
                "8": {
                    "class_type": "VAEDecode",
                    "inputs": {
                        "samples": ["7", 0],
                        "vae": ["3", 0]
                    }
                },
                "9": {
                    "class_type": "SaveImage",
                    "inputs": {
                        "images": ["8", 0],
                        "filename_prefix": "osminiai_z_image_turbo"
                    }
                }
            })
        }
    }
}

/// Build a stock ComfyUI API prompt graph for local Wan2.1 text-to-video generation
/// (no custom nodes required).
pub fn build_text_to_video_workflow(
    model_id: &str,
    prompt: &str,
    negative_prompt: &str,
    width: u32,
    height: u32,
    length: u32,
    steps: u32,
    seed: u64,
) -> serde_json::Value {
    let w = if width == 0 { 832 } else { width };
    let h = if height == 0 { 480 } else { height };
    let len = if length == 0 { 33 } else { length };
    let s = if steps == 0 { 20 } else { steps };
    let unet_name = match model_id {
        "video-wan21-1.3b-bf16" => "wan2.1_t2v_1.3B_bf16.safetensors",
        "video-wan21-14b-fp8" => "wan2.1_t2v_14B_fp8_e4m3fn.safetensors",
        _ => "wan2.1_t2v_1.3B_fp16.safetensors",
    };
    json!({
        "1": {
            "class_type": "UNETLoader",
            "inputs": {
                "unet_name": unet_name,
                "weight_dtype": "default"
            }
        },
        "2": {
            "class_type": "CLIPLoader",
            "inputs": {
                "clip_name": "umt5_xxl_fp8_e4m3fn_scaled.safetensors",
                "type": "wan"
            }
        },
        "3": {
            "class_type": "VAELoader",
            "inputs": {
                "vae_name": "wan_2.1_vae.safetensors"
            }
        },
        "4": {
            "class_type": "CLIPTextEncode",
            "inputs": {
                "text": prompt,
                "clip": ["2", 0]
            }
        },
        "5": {
            "class_type": "CLIPTextEncode",
            "inputs": {
                "text": negative_prompt,
                "clip": ["2", 0]
            }
        },
        "6": {
            "class_type": "EmptyHunyuanLatentVideo",
            "inputs": {
                "width": w,
                "height": h,
                "length": len,
                "batch_size": 1
            }
        },
        "7": {
            "class_type": "KSampler",
            "inputs": {
                "model": ["1", 0],
                "seed": seed,
                "steps": s,
                "cfg": 6.0,
                "sampler_name": "uni_pc",
                "scheduler": "simple",
                "positive": ["4", 0],
                "negative": ["5", 0],
                "latent_image": ["6", 0],
                "denoise": 1.0
            }
        },
        "8": {
            "class_type": "VAEDecode",
            "inputs": {
                "samples": ["7", 0],
                "vae": ["3", 0]
            }
        },
        "9": {
            "class_type": "SaveAnimatedWEBP",
            "inputs": {
                "images": ["8", 0],
                "filename_prefix": "osminiai_wan21_video",
                "fps": 16.0,
                "lossless": false,
                "quality": 85,
                "method": "default"
            }
        }
    })
}

/// Immediately unload any Ollama models currently resident in GPU VRAM via
/// `GET {ollama_base}/api/ps` + `POST {ollama_base}/api/chat` (`keep_alive: 0`).
pub async fn unload_ollama_models(ollama_base: &str) -> Vec<String> {
    let Ok(base) = validate_loopback_ollama_url(ollama_base) else {
        return Vec::new();
    };
    let Ok(client) = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
    else {
        return Vec::new();
    };
    let ps_url = format!("{base}/api/ps");
    let Ok(resp) = client.get(&ps_url).send().await else {
        return Vec::new();
    };
    if !resp.status().is_success() {
        return Vec::new();
    }
    let body: serde_json::Value = resp.json().await.unwrap_or_default();
    let names: Vec<String> = body["models"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| {
            m["name"]
                .as_str()
                .or_else(|| m["model"].as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
        })
        .collect();

    let mut unloaded = Vec::new();
    let chat_url = format!("{base}/api/chat");
    for name in names {
        let res = client
            .post(&chat_url)
            .json(&json!({
                "model": name,
                "messages": [],
                "keep_alive": 0,
            }))
            .send()
            .await;
        if let Ok(r) = res {
            if r.status().is_success() {
                unloaded.push(name);
            }
        }
    }
    // Wait until Ollama reports no loaded models, so generation does not share the GPU.
    for _ in 0..20 {
        let Ok(resp) = client.get(&ps_url).send().await else {
            break;
        };
        let body: serde_json::Value = resp.json().await.unwrap_or_default();
        let still = body["models"].as_array().map(|a| !a.is_empty()).unwrap_or(false);
        if !still {
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    unloaded
}

/// Active Ollama inference counter used to prevent ComfyUI media runs from
/// unloading Ollama VRAM while a local chat or coding run is mid-job.
pub static ACTIVE_OLLAMA_RUNS: AtomicUsize = AtomicUsize::new(0);

/// RAII guard that increments `ACTIVE_OLLAMA_RUNS` on entry and decrements it on drop.
pub struct OllamaRunGuard {
    _private: (),
}

impl OllamaRunGuard {
    pub fn enter() -> Self {
        ACTIVE_OLLAMA_RUNS.fetch_add(1, Ordering::SeqCst);
        Self { _private: () }
    }
}

impl Drop for OllamaRunGuard {
    fn drop(&mut self) {
        ACTIVE_OLLAMA_RUNS.fetch_sub(1, Ordering::SeqCst);
    }
}

const CLOUD_MEDIA_UNAVAILABLE_MSG: &str = "OSminiAI does not have an online image or video service connected yet. Run this on a PC with enough graphics memory, or use ComfyUI or an online generator directly.";
const OLLAMA_BUSY_MEDIA_MSG: &str = "A local chat or coding run is using your graphics card right now. Wait for it to finish, then try again.";
const COMFYUI_MODEL_MISSING_MSG: &str = "Model files are not installed in ComfyUI yet. Download them first or choose an installed model.";
const COMFYUI_OOM_MSG: &str = "Not enough graphics memory for this size. Try a smaller width/height or fewer frames.";

fn random_media_seed() -> u64 {
    let bytes = *uuid::Uuid::new_v4().as_bytes();
    let raw = u64::from_le_bytes([
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
    ]);
    (raw % 999_999_999_999) + 1
}

fn clamp_dimension(val: u32) -> u32 {
    let clamped = val.clamp(256, 1536);
    (clamped / 16) * 16
}

fn clamp_steps(val: u32) -> u32 {
    val.clamp(1, 50)
}

fn clamp_video_length(val: u32) -> u32 {
    val.clamp(9, 81)
}

pub(crate) fn translate_comfyui_error(raw: &str) -> String {
    let lower = raw.to_ascii_lowercase();
    if lower.contains("outofmemoryerror")
        || lower.contains("cuda out of memory")
        || lower.contains("out of memory")
        || lower.contains("allocation on device")
        || lower.contains("cublas_status_alloc_failed")
    {
        return COMFYUI_OOM_MSG.to_string();
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        "ComfyUI reported an error while generating the media.".to_string()
    } else {
        format!("ComfyUI error: {trimmed}")
    }
}

#[derive(Debug, Clone, Default)]
pub struct CustomWorkflowMapping {
    pub prompt_node_id: Option<String>,
    pub prompt_input_key: Option<String>,
    pub negative_node_id: Option<String>,
    pub negative_input_key: Option<String>,
    pub seed_node_id: Option<String>,
    pub seed_input_key: Option<String>,
}

fn sorted_node_ids(graph: &serde_json::Map<String, serde_json::Value>) -> Vec<String> {
    let mut ids: Vec<String> = graph.keys().cloned().collect();
    ids.sort_by(|a, b| match (a.parse::<u64>(), b.parse::<u64>()) {
        (Ok(na), Ok(nb)) => na.cmp(&nb).then_with(|| a.cmp(b)),
        (Ok(_), Err(_)) => std::cmp::Ordering::Less,
        (Err(_), Ok(_)) => std::cmp::Ordering::Greater,
        (Err(_), Err(_)) => a.cmp(b),
    });
    ids
}

fn unwrap_comfy_prompt_graph(
    raw_json: &serde_json::Value,
) -> Result<serde_json::Map<String, serde_json::Value>, String> {
    let root = raw_json
        .as_object()
        .ok_or_else(|| "Custom ComfyUI workflow must be a JSON object.".to_string())?;
    let candidate = if let Some(inner) = root.get("prompt").and_then(|v| v.as_object()) {
        if inner
            .values()
            .any(|v| v.get("class_type").and_then(|c| c.as_str()).is_some())
        {
            inner
        } else {
            root
        }
    } else {
        root
    };
    let looks_like_api = candidate.values().any(|v| {
        v.get("class_type").and_then(|c| c.as_str()).is_some() && v.get("inputs").is_some()
    });
    if candidate.is_empty() || !looks_like_api {
        return Err(
            "Custom workflow must be a ComfyUI API-format JSON file (with node class_type and inputs)."
                .to_string(),
        );
    }
    Ok(candidate.clone())
}

fn pick_text_input_key(
    inputs: &serde_json::Map<String, serde_json::Value>,
    explicit_key: Option<&str>,
) -> String {
    if let Some(k) = explicit_key.map(str::trim).filter(|s| !s.is_empty()) {
        return k.to_string();
    }
    for key in ["text", "prompt", "positive", "string"] {
        if inputs.get(key).is_some_and(|v| v.is_string()) {
            return key.to_string();
        }
    }
    for key in ["text", "prompt"] {
        if inputs.contains_key(key) {
            return key.to_string();
        }
    }
    "text".to_string()
}

/// Patch a user-supplied ComfyUI API-format workflow JSON with prompt, optional
/// negative prompt, and seed, honoring explicit node/key mappings or
/// auto-detecting positive `CLIPTextEncode`/prompt and `KSampler`/`RandomNoise`
/// seed nodes.
pub fn patch_custom_workflow(
    raw_json: &serde_json::Value,
    prompt: &str,
    negative_prompt: Option<&str>,
    seed: u64,
    mapping: &CustomWorkflowMapping,
) -> Result<serde_json::Value, String> {
    let mut graph = unwrap_comfy_prompt_graph(raw_json)?;
    let node_ids = sorted_node_ids(&graph);

    let mut positive_refs: HashSet<String> = HashSet::new();
    let mut negative_refs: HashSet<String> = HashSet::new();
    for (id, node) in &graph {
        if let Some(title) = node
            .get("_meta")
            .and_then(|m| m.get("title"))
            .and_then(|t| t.as_str())
        {
            let lower = title.to_ascii_lowercase();
            if lower.contains("negative") || lower == "neg" || lower.starts_with("neg ") {
                negative_refs.insert(id.clone());
            }
        }
        if let Some(inputs) = node.get("inputs").and_then(|v| v.as_object()) {
            if let Some(pos_id) = inputs
                .get("positive")
                .and_then(|v| v.as_array())
                .and_then(|arr| arr.first())
                .and_then(|v| v.as_str())
            {
                positive_refs.insert(pos_id.to_string());
            }
            if let Some(neg_id) = inputs
                .get("negative")
                .and_then(|v| v.as_array())
                .and_then(|arr| arr.first())
                .and_then(|v| v.as_str())
            {
                negative_refs.insert(neg_id.to_string());
            }
        }
    }

    // 1. Patch positive prompt node.
    let chosen_pos_id: String = if let Some(explicit_id) = mapping
        .prompt_node_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let Some(node) = graph.get_mut(explicit_id) else {
            return Err(format!(
                "Custom workflow does not contain prompt_node_id '{explicit_id}'."
            ));
        };
        let inputs = node
            .get_mut("inputs")
            .and_then(|v| v.as_object_mut())
            .ok_or_else(|| format!("Node '{explicit_id}' is missing an inputs object."))?;
        let key = pick_text_input_key(inputs, mapping.prompt_input_key.as_deref());
        inputs.insert(key, json!(prompt));
        explicit_id.to_string()
    } else {
        let is_text_prompt_node = |node: &serde_json::Value| -> Option<&'static str> {
            let ct = node
                .get("class_type")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            let inputs = node.get("inputs").and_then(|v| v.as_object())?;
            let is_encode_class = ct.contains("cliptextencode")
                || ct.contains("textencode")
                || ct.contains("prompt");
            if !is_encode_class {
                return None;
            }
            if inputs.get("text").is_some_and(|v| v.is_string()) {
                Some("text")
            } else if inputs.get("prompt").is_some_and(|v| v.is_string()) {
                Some("prompt")
            } else {
                None
            }
        };

        // A single encoder can feed both positive and negative, e.g.
        // TextEncodeQwenImage21 outputs 0 = positive, 1 = negative. Such a node is
        // still the positive prompt node when a sampler uses its output as positive.
        let shared_pos_neg: HashSet<String> = positive_refs
            .intersection(&negative_refs)
            .cloned()
            .collect();
        let detected = node_ids
            .iter()
            .find_map(|id| {
                if shared_pos_neg.contains(id) {
                    let key = is_text_prompt_node(graph.get(id)?)?;
                    Some((id.clone(), key))
                } else {
                    None
                }
            })
            .or_else(|| {
                node_ids.iter().find_map(|id| {
                    if positive_refs.contains(id) && !negative_refs.contains(id) {
                    let key = is_text_prompt_node(graph.get(id)?)?;
                    Some((id.clone(), key))
                } else {
                    None
                }
            })
            })
            .or_else(|| {
                node_ids.iter().find_map(|id| {
                    if !negative_refs.contains(id) {
                        let key = is_text_prompt_node(graph.get(id)?)?;
                        Some((id.clone(), key))
                    } else {
                        None
                    }
                })
            })
            .or_else(|| {
                node_ids.iter().find_map(|id| {
                    if negative_refs.contains(id) {
                        return None;
                    }
                    let inputs = graph.get(id)?.get("inputs")?.as_object()?;
                    if inputs.get("text").is_some_and(|v| v.is_string()) {
                        Some((id.clone(), "text"))
                    } else if inputs.get("prompt").is_some_and(|v| v.is_string()) {
                        Some((id.clone(), "prompt"))
                    } else {
                        None
                    }
                })
            });

        let Some((pos_id, default_key)) = detected else {
            return Err(
                "Could not find a prompt text node in the custom workflow. Specify prompt_node_id and prompt_input_key."
                    .to_string(),
            );
        };
        if let Some(inputs) = graph
            .get_mut(&pos_id)
            .and_then(|n| n.get_mut("inputs"))
            .and_then(|v| v.as_object_mut())
        {
            let key = mapping
                .prompt_input_key
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(default_key);
            inputs.insert(key.to_string(), json!(prompt));
        }
        pos_id
    };

    // 2. Patch negative prompt node if provided.
    if let Some(neg_id) = mapping
        .negative_node_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if let Some(neg_text) = negative_prompt {
            let Some(node) = graph.get_mut(neg_id) else {
                return Err(format!(
                    "Custom workflow does not contain negative_node_id '{neg_id}'."
                ));
            };
            let inputs = node
                .get_mut("inputs")
                .and_then(|v| v.as_object_mut())
                .ok_or_else(|| format!("Node '{neg_id}' is missing an inputs object."))?;
            let key = pick_text_input_key(inputs, mapping.negative_input_key.as_deref());
            inputs.insert(key, json!(neg_text));
        }
    } else if let Some(neg_text) = negative_prompt.filter(|s| !s.trim().is_empty()) {
        let detected_neg = node_ids.iter().find_map(|id| {
            if id == &chosen_pos_id || !negative_refs.contains(id) {
                return None;
            }
            let node = graph.get(id)?;
            let inputs = node.get("inputs")?.as_object()?;
            if inputs.get("text").is_some_and(|v| v.is_string()) {
                Some((id.clone(), "text"))
            } else if inputs.get("prompt").is_some_and(|v| v.is_string()) {
                Some((id.clone(), "prompt"))
            } else {
                None
            }
        });
        if let Some((neg_id, default_key)) = detected_neg {
            if let Some(inputs) = graph
                .get_mut(&neg_id)
                .and_then(|n| n.get_mut("inputs"))
                .and_then(|v| v.as_object_mut())
            {
                let key = mapping
                    .negative_input_key
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(default_key);
                inputs.insert(key.to_string(), json!(neg_text));
            }
        }
    }

    // 3. Patch seed node.
    if let Some(explicit_seed_id) = mapping
        .seed_node_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let Some(node) = graph.get_mut(explicit_seed_id) else {
            return Err(format!(
                "Custom workflow does not contain seed_node_id '{explicit_seed_id}'."
            ));
        };
        let inputs = node
            .get_mut("inputs")
            .and_then(|v| v.as_object_mut())
            .ok_or_else(|| format!("Node '{explicit_seed_id}' is missing an inputs object."))?;
        let key = mapping
            .seed_input_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .unwrap_or_else(|| {
                if inputs.contains_key("noise_seed") {
                    "noise_seed".to_string()
                } else {
                    "seed".to_string()
                }
            });
        inputs.insert(key, json!(seed));
    } else {
        let detected_seed = node_ids.iter().find_map(|id| {
            let node = graph.get(id)?;
            let ct = node.get("class_type")?.as_str()?;
            let ct_low = ct.to_ascii_lowercase();
            let is_seed_node = matches!(
                ct,
                "KSampler"
                    | "KSamplerAdvanced"
                    | "RandomNoise"
                    | "SamplerCustom"
                    | "SamplerCustomAdvanced"
            ) || ct_low.contains("sampler")
                || ct_low.contains("noise");
            if !is_seed_node {
                return None;
            }
            let inputs = node.get("inputs")?.as_object()?;
            if inputs
                .get("seed")
                .is_some_and(|v| v.is_number() || v.is_null())
            {
                Some((id.clone(), "seed"))
            } else if inputs
                .get("noise_seed")
                .is_some_and(|v| v.is_number() || v.is_null())
            {
                Some((id.clone(), "noise_seed"))
            } else {
                None
            }
        });
        if let Some((seed_id, default_key)) = detected_seed {
            if let Some(inputs) = graph
                .get_mut(&seed_id)
                .and_then(|n| n.get_mut("inputs"))
                .and_then(|v| v.as_object_mut())
            {
                let key = mapping
                    .seed_input_key
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(default_key);
                inputs.insert(key.to_string(), json!(seed));
            }
        }
    }

    Ok(serde_json::Value::Object(graph))
}

// ---------------------------------------------------------------------------
// Managed ComfyUI media job registry & lifecycle
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MediaJobStatus {
    pub job_id: String,
    pub category: String,
    pub model_id: String,
    pub status: String,
    pub phase: String,
    pub prompt_id: Option<String>,
    pub workspace_path: Option<String>,
    pub output_filename: Option<String>,
    pub output_bytes: Option<u64>,
    pub error: Option<String>,
    pub unloaded_ollama: Vec<String>,
    pub freed_comfyui: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    #[serde(default)]
    pub updated_ms: u64,
}

impl MediaJobStatus {
    pub fn idle() -> Self {
        Self {
            job_id: String::new(),
            category: String::new(),
            model_id: String::new(),
            status: "idle".to_string(),
            phase: String::new(),
            prompt_id: None,
            workspace_path: None,
            output_filename: None,
            output_bytes: None,
            error: None,
            unloaded_ollama: Vec::new(),
            freed_comfyui: false,
            agent_id: None,
            session: None,
            updated_ms: 0,
        }
    }
}

fn now_epoch_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

static MEDIA_JOBS_PERSIST_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

pub fn load_persisted_media_jobs(home: &Path) -> Vec<MediaJobStatus> {
    let _guard = MEDIA_JOBS_PERSIST_LOCK.lock();
    let path = home.join(MEDIA_JOBS_FILE_NAME);
    fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str::<Vec<MediaJobStatus>>(&raw).ok())
        .unwrap_or_default()
}

pub fn upsert_persisted_media_job(home: &Path, status: &MediaJobStatus) {
    if status.job_id.trim().is_empty() {
        return;
    }
    let _guard = MEDIA_JOBS_PERSIST_LOCK.lock();
    if fs::create_dir_all(home).is_err() {
        return;
    }
    let path = home.join(MEDIA_JOBS_FILE_NAME);
    let mut jobs: Vec<MediaJobStatus> = fs::read_to_string(&path)
        .ok()
        .and_then(|raw| serde_json::from_str::<Vec<MediaJobStatus>>(&raw).ok())
        .unwrap_or_default();

    if let Some(existing) = jobs.iter_mut().find(|j| j.job_id == status.job_id) {
        *existing = status.clone();
    } else {
        jobs.push(status.clone());
    }
    if jobs.len() > MAX_PERSISTED_MEDIA_JOBS {
        let drop_n = jobs.len() - MAX_PERSISTED_MEDIA_JOBS;
        jobs.drain(..drop_n);
    }
    if let Ok(mut tmp) = tempfile::NamedTempFile::new_in(home) {
        use std::io::Write as _;
        if let Ok(json) = serde_json::to_string_pretty(&jobs) {
            if tmp.write_all(json.as_bytes()).is_ok() && tmp.write_all(b"\n").is_ok() {
                let _ = tmp.persist(&path);
            }
        }
    }
}

fn is_active_media_status(status: &str) -> bool {
    matches!(status, "queued" | "running")
}

struct ActiveMediaJob {
    job_id: String,
    comfyui_base: String,
    prompt_id: Option<String>,
    home: Option<PathBuf>,
    agent_id: Option<String>,
    suppress_agent_notify: bool,
    cancel_tx: tokio::sync::watch::Sender<bool>,
    abort_handle: Option<tokio::task::AbortHandle>,
}

struct MediaJobRegistryInner {
    status: MediaJobStatus,
    active: Option<ActiveMediaJob>,
}

pub(crate) struct MediaJobRegistry {
    inner: Mutex<MediaJobRegistryInner>,
}

impl MediaJobRegistry {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(MediaJobRegistryInner {
                status: MediaJobStatus::idle(),
                active: None,
            }),
        })
    }

    pub(crate) fn status(&self) -> MediaJobStatus {
        self.inner.lock().status.clone()
    }

    pub(crate) fn is_busy(&self) -> bool {
        is_active_media_status(&self.inner.lock().status.status)
    }

    pub(crate) fn set_phase_if_idle(&self, category: ModelCategory, phase: &str) {
        let mut inner = self.inner.lock();
        if !is_active_media_status(&inner.status.status) {
            inner.status = MediaJobStatus {
                category: category.as_str().to_string(),
                status: "starting".to_string(),
                phase: phase.to_string(),
                updated_ms: now_epoch_ms(),
                ..MediaJobStatus::idle()
            };
        }
    }

    pub(crate) fn clear_starting_if_not_active(&self) {
        let mut inner = self.inner.lock();
        if inner.status.status == "starting" {
            inner.status = MediaJobStatus::idle();
        }
    }

    /// True when a local ComfyUI media job is queued or running.
    pub(crate) fn local_job_active(&self) -> bool {
        let inner = self.inner.lock();
        is_active_media_status(&inner.status.status)
            && inner
                .active
                .as_ref()
                .is_some_and(|a| !a.comfyui_base.trim().is_empty())
    }

    /// Drop a reserved job that has not been submitted to ComfyUI yet.
    pub(crate) fn release_unsubmitted(&self, job_id: &str) {
        let mut inner = self.inner.lock();
        let unsubmitted = inner
            .active
            .as_ref()
            .is_some_and(|a| a.job_id == job_id && a.prompt_id.is_none());
        if unsubmitted && inner.status.job_id == job_id {
            inner.active = None;
            inner.status = MediaJobStatus::idle();
        }
    }

    pub(crate) fn try_begin(
        &self,
        category: ModelCategory,
        model_id: String,
        comfyui_base: String,
    ) -> Result<(String, tokio::sync::watch::Receiver<bool>), String> {
        let mut inner = self.inner.lock();
        if let Some(reserved) = AGENT_RESERVED_JOB.try_with(|v| v.borrow().clone()).ok().flatten() {
            if inner.status.job_id == reserved
                && is_active_media_status(&inner.status.status)
                && inner
                    .active
                    .as_ref()
                    .is_some_and(|a| a.job_id == reserved && a.prompt_id.is_none())
            {
                inner.status.model_id = model_id.clone();
                inner.status.category = category.as_str().to_string();
                if let Some(active) = inner.active.as_mut() {
                    active.comfyui_base = comfyui_base;
                    return Ok((reserved, active.cancel_tx.subscribe()));
                }
            }
        }
        if is_active_media_status(&inner.status.status) {
            return Err(
                "Another image or video generation is already running. Wait for it to finish or cancel it first."
                    .to_string(),
            );
        }
        let job_id = format!("media-{}", &uuid::Uuid::new_v4().to_string()[..8]);
        let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
        inner.status = MediaJobStatus {
            job_id: job_id.clone(),
            category: category.as_str().to_string(),
            model_id,
            status: "queued".to_string(),
            phase: "Preparing graphics memory".to_string(),
            prompt_id: None,
            workspace_path: None,
            output_filename: None,
            output_bytes: None,
            error: None,
            unloaded_ollama: Vec::new(),
            freed_comfyui: false,
            agent_id: None,
            session: None,
            updated_ms: now_epoch_ms(),
        };
        inner.active = Some(ActiveMediaJob {
            job_id: job_id.clone(),
            comfyui_base,
            prompt_id: None,
            home: None,
            agent_id: None,
            suppress_agent_notify: false,
            cancel_tx,
            abort_handle: None,
        });
        Ok((job_id, cancel_rx))
    }

    pub(crate) fn set_job_context(
        &self,
        job_id: &str,
        home: PathBuf,
        agent_id: Option<String>,
        session: Option<String>,
    ) {
        let snapshot = {
            let mut inner = self.inner.lock();
            if inner.status.job_id == job_id {
                inner.status.agent_id = agent_id.clone();
                inner.status.session = session;
                inner.status.updated_ms = now_epoch_ms();
            }
            if let Some(ref mut active) = inner.active {
                if active.job_id == job_id {
                    active.home = Some(home.clone());
                    active.agent_id = agent_id;
                }
            }
            if inner.status.job_id == job_id {
                Some(inner.status.clone())
            } else {
                None
            }
        };
        if let Some(st) = snapshot {
            upsert_persisted_media_job(&home, &st);
        }
    }

    pub(crate) fn set_suppress_agent_notify(&self, job_id: &str, suppress: bool) {
        let mut inner = self.inner.lock();
        if let Some(ref mut active) = inner.active {
            if active.job_id == job_id {
                active.suppress_agent_notify = suppress;
            }
        }
    }

    fn set_unloaded_ollama(&self, job_id: &str, unloaded: Vec<String>) {
        let mut inner = self.inner.lock();
        if inner.status.job_id == job_id {
            inner.status.unloaded_ollama = unloaded;
        }
    }

    fn set_prompt_id(&self, job_id: &str, prompt_id: String) {
        let mut inner = self.inner.lock();
        if inner.status.job_id == job_id && inner.status.status != "cancelled" {
            inner.status.prompt_id = Some(prompt_id.clone());
            inner.status.phase = "Queued in ComfyUI".to_string();
            inner.status.updated_ms = now_epoch_ms();
        }
        if let Some(ref mut active) = inner.active {
            if active.job_id == job_id {
                active.prompt_id = Some(prompt_id);
            }
        }
    }

    pub(crate) fn set_abort_handle(&self, job_id: &str, handle: tokio::task::AbortHandle) {
        let mut inner = self.inner.lock();
        if let Some(ref mut active) = inner.active {
            if active.job_id == job_id {
                active.abort_handle = Some(handle);
            }
        }
    }

    pub(crate) fn set_state(&self, job_id: &str, status: &str, phase: &str) {
        let mut inner = self.inner.lock();
        if inner.status.job_id == job_id && inner.status.status != "cancelled" {
            inner.status.status = status.to_string();
            inner.status.phase = phase.to_string();
            inner.status.updated_ms = now_epoch_ms();
        }
    }

    fn set_freed_comfyui(&self, job_id: &str, freed: bool) {
        let mut inner = self.inner.lock();
        if inner.status.job_id == job_id {
            inner.status.freed_comfyui = freed;
        }
    }

    pub(crate) fn finish_completed(
        &self,
        job_id: &str,
        workspace_path: String,
        output_filename: String,
        output_bytes: u64,
    ) {
        let (home_opt, agent_opt, final_status) = {
            let mut inner = self.inner.lock();
            let active_meta = if inner.active.as_ref().is_some_and(|a| a.job_id == job_id) {
                inner.active.take()
            } else {
                None
            };
            if inner.status.job_id != job_id || inner.status.status == "cancelled" {
                return;
            }
            inner.status.status = "completed".to_string();
            inner.status.phase = "Completed".to_string();
            inner.status.workspace_path = Some(workspace_path);
            inner.status.output_filename = Some(output_filename);
            inner.status.output_bytes = Some(output_bytes);
            inner.status.error = None;
            inner.status.updated_ms = now_epoch_ms();
            let home_opt = active_meta.as_ref().and_then(|a| a.home.clone());
            let agent_opt = active_meta
                .as_ref()
                .and_then(|a| a.agent_id.clone())
                .or_else(|| inner.status.agent_id.clone());
            (home_opt, agent_opt, inner.status.clone())
        };
        if let Some(ref home) = home_opt {
            upsert_persisted_media_job(home, &final_status);
            if let Some(ref agent_id) = agent_opt {
                crate::bots::append_agent_media_result(home, agent_id, &final_status);
            }
        }
    }

    pub(crate) fn finish_failed(&self, job_id: &str, error: String) {
        let (home_opt, agent_opt, suppress_notify, final_status) = {
            let mut inner = self.inner.lock();
            let active_meta = if inner.active.as_ref().is_some_and(|a| a.job_id == job_id) {
                inner.active.take()
            } else {
                None
            };
            if inner.status.job_id != job_id || inner.status.status == "cancelled" {
                return;
            }
            inner.status.status = "failed".to_string();
            inner.status.phase = "Failed".to_string();
            inner.status.error = Some(error);
            inner.status.updated_ms = now_epoch_ms();
            let home_opt = active_meta.as_ref().and_then(|a| a.home.clone());
            let agent_opt = active_meta
                .as_ref()
                .and_then(|a| a.agent_id.clone())
                .or_else(|| inner.status.agent_id.clone());
            let suppress = active_meta
                .as_ref()
                .is_some_and(|a| a.suppress_agent_notify);
            (home_opt, agent_opt, suppress, inner.status.clone())
        };
        if let Some(ref home) = home_opt {
            upsert_persisted_media_job(home, &final_status);
            if !suppress_notify {
                if let Some(ref agent_id) = agent_opt {
                    crate::bots::append_agent_media_result(home, agent_id, &final_status);
                }
            }
        }
    }

    pub(crate) fn clear_active(&self, job_id: &str) {
        let mut inner = self.inner.lock();
        if inner.active.as_ref().is_some_and(|a| a.job_id == job_id) {
            inner.active = None;
        }
    }

    pub(crate) async fn cancel_active(&self) -> (bool, MediaJobStatus) {
        let active_info = {
            let mut inner = self.inner.lock();
            if let Some(active) = inner.active.take() {
                let _ = active.cancel_tx.send(true);
                if let Some(handle) = active.abort_handle {
                    handle.abort();
                }
                if inner.status.job_id == active.job_id
                    && is_active_media_status(&inner.status.status)
                {
                    inner.status.status = "cancelled".to_string();
                    inner.status.phase = "Cancelled".to_string();
                    inner.status.error = None;
                    inner.status.updated_ms = now_epoch_ms();
                }
                Some((
                    active.job_id,
                    active.comfyui_base,
                    active.prompt_id,
                    active.home,
                    inner.status.clone(),
                ))
            } else {
                None
            }
        };

        if let Some((job_id, comfyui_base, prompt_id, home_opt, snap)) = active_info {
            if let Some(ref home) = home_opt {
                upsert_persisted_media_job(home, &snap);
            }
            if !comfyui_base.is_empty() {
                if let Ok(client) = reqwest::Client::builder()
                    .no_proxy()
                    .timeout(Duration::from_secs(3))
                    .build()
                {
                    let _ = client
                        .post(format!("{comfyui_base}/interrupt"))
                        .json(&json!({}))
                        .send()
                        .await;
                    if let Some(pid) = prompt_id.filter(|s| !s.is_empty()) {
                        let _ = client
                            .post(format!("{comfyui_base}/queue"))
                            .json(&json!({ "delete": [pid] }))
                            .send()
                            .await;
                    }
                }
                if free_comfyui_memory(&comfyui_base).await {
                    self.set_freed_comfyui(&job_id, true);
                }
            }
            return (true, self.status());
        }

        (false, self.status())
    }
}

static MEDIA_JOBS: LazyLock<Arc<MediaJobRegistry>> = LazyLock::new(MediaJobRegistry::new);

tokio::task_local! {
    static AGENT_RESERVED_JOB: std::cell::RefCell<Option<String>>;
    static AGENT_MEDIA_SIGNAL: tokio::sync::mpsc::UnboundedSender<AgentMediaSignal>;
}

#[derive(Debug)]
enum AgentMediaSignal {
    LocalStarted { job_id: String },
}


fn reserve_agent_local_job(
    registry: &MediaJobRegistry,
    home: &Path,
    req: &MediaGenerateRequest,
    category: ModelCategory,
    comfyui_base: &str,
) {
    if AGENT_RESERVED_JOB.try_with(|v| v.borrow().is_some()).unwrap_or(false) {
        return;
    }
    let Ok((job_id, _)) = registry.try_begin(
        category,
        "local".to_string(),
        comfyui_base.to_string(),
    ) else {
        return;
    };
    registry.set_job_context(
        &job_id,
        home.to_path_buf(),
        req.agent_id.clone(),
        req.session.clone(),
    );
    let _ = AGENT_RESERVED_JOB.try_with(|slot| {
        *slot.borrow_mut() = Some(job_id.clone());
    });
    signal_local_media_started(&job_id);
}

fn signal_local_media_started(job_id: &str) {
    let _ = AGENT_MEDIA_SIGNAL.try_with(|tx| {
        let _ = tx.send(AgentMediaSignal::LocalStarted {
            job_id: job_id.to_string(),
        });
    });
}


pub(crate) fn release_reserved_local_media_job(registry: &MediaJobRegistry) {
    let reserved = AGENT_RESERVED_JOB
        .try_with(|v| v.borrow().clone())
        .ok()
        .flatten();
    if let Some(job_id) = reserved {
        registry.release_unsubmitted(&job_id);
    }
}

fn agent_defer_requested() -> bool {
    AGENT_MEDIA_SIGNAL.try_with(|_| ()).is_ok()
}

/// True when a local ComfyUI image/video job is still running.
pub fn local_media_generation_active() -> bool {
    MEDIA_JOBS.local_job_active()
}


pub(crate) fn shared_media_registry() -> Arc<MediaJobRegistry> {
    Arc::clone(&MEDIA_JOBS)
}

pub(crate) fn is_media_job_busy() -> bool {
    MEDIA_JOBS.is_busy()
}

async fn check_comfyui_reachable(comfyui_base: &str) -> bool {
    let Ok(client) = reqwest::Client::builder()
        .no_proxy()
        .connect_timeout(Duration::from_secs(3))
        .timeout(Duration::from_secs(3))
        .build()
    else {
        return false;
    };
    client
        .get(format!("{comfyui_base}/system_stats"))
        .send()
        .await
        .is_ok_and(|r| r.status().is_success())
}

async fn free_comfyui_memory(comfyui_base: &str) -> bool {
    let Ok(client) = reqwest::Client::builder()
        .no_proxy()
        .connect_timeout(Duration::from_secs(3))
        .timeout(Duration::from_secs(5))
        .build()
    else {
        return false;
    };
    client
        .post(format!("{comfyui_base}/free"))
        .json(&json!({
            "unload_models": true,
            "free_memory": true
        }))
        .send()
        .await
        .is_ok_and(|r| r.status().is_success())
}

fn extract_comfyui_history_error(entry: &serde_json::Value) -> Option<String> {
    let status = entry.get("status")?;
    let status_str = status
        .get("status_str")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    if !status_str.eq_ignore_ascii_case("error") {
        return None;
    }
    if let Some(messages) = status.get("messages").and_then(|v| v.as_array()) {
        for msg in messages {
            if let Some(arr) = msg.as_array() {
                if arr.first().and_then(|v| v.as_str()) == Some("execution_error") {
                    if let Some(detail) = arr.get(1) {
                        let exc_type = detail
                            .get("exception_type")
                            .and_then(|v| v.as_str())
                            .unwrap_or("");
                        let exc_msg = detail
                            .get("exception_message")
                            .and_then(|v| v.as_str())
                            .or_else(|| detail.get("message").and_then(|v| v.as_str()))
                            .unwrap_or("");
                        let combined = match (exc_type.is_empty(), exc_msg.is_empty()) {
                            (false, false) => format!("{exc_type}: {exc_msg}"),
                            (false, true) => exc_type.to_string(),
                            (true, false) => exc_msg.to_string(),
                            (true, true) => "ComfyUI execution error".to_string(),
                        };
                        return Some(combined);
                    }
                }
            }
        }
    }
    Some(
        status
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or("ComfyUI execution error")
            .to_string(),
    )
}

fn extract_comfyui_history_output(entry: &serde_json::Value) -> Option<(String, String, String)> {
    let outputs = entry.get("outputs")?.as_object()?;
    for node_out in outputs.values() {
        for key in ["images", "gifs", "videos"] {
            if let Some(items) = node_out.get(key).and_then(|v| v.as_array()) {
                for item in items {
                    if let Some(filename) = item
                        .get("filename")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        let subfolder = item
                            .get("subfolder")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        let file_type = item
                            .get("type")
                            .and_then(|v| v.as_str())
                            .filter(|s| !s.is_empty())
                            .unwrap_or("output")
                            .to_string();
                        return Some((filename.to_string(), subfolder, file_type));
                    }
                }
            }
        }
    }
    None
}

fn sanitize_output_filename(raw: &str, category: ModelCategory) -> String {
    let base = Path::new(raw)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    let cleaned: String = base
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('.');
    if trimmed.is_empty() {
        match category {
            ModelCategory::Video => "output.webp".to_string(),
            _ => "output.png".to_string(),
        }
    } else {
        trimmed.to_string()
    }
}

fn queue_contains_prompt(queue_val: &serde_json::Value, key: &str, prompt_id: &str) -> bool {
    queue_val
        .get(key)
        .and_then(|v| v.as_array())
        .is_some_and(|items| {
            items.iter().any(|item| {
                item.as_array()
                    .and_then(|arr| arr.get(1))
                    .and_then(|v| v.as_str())
                    == Some(prompt_id)
            })
        })
}

enum MediaMonitorOutcome {
    Completed {
        workspace_path: String,
        output_filename: String,
        output_bytes: u64,
    },
    Failed(String),
    Cancelled,
}

#[allow(clippy::too_many_arguments)]
async fn run_media_poll_and_fetch(
    registry: &MediaJobRegistry,
    job_id: &str,
    category: ModelCategory,
    comfyui_base: &str,
    prompt_id: &str,
    workspace: &Path,
    poll_interval: Duration,
    cancel_rx: &mut tokio::sync::watch::Receiver<bool>,
) -> MediaMonitorOutcome {
    let client = match reqwest::Client::builder()
        .no_proxy()
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(30))
        .build()
    {
        Ok(c) => c,
        Err(e) => {
            return MediaMonitorOutcome::Failed(format!("Could not build ComfyUI client: {e}"));
        }
    };

    let history_url = format!(
        "{comfyui_base}/history/{}",
        utf8_percent_encode(prompt_id, NON_ALPHANUMERIC)
    );
    let queue_url = format!("{comfyui_base}/queue");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(1200);
    let mut consecutive_history_errors: u32 = 0;

    loop {
        if *cancel_rx.borrow() {
            return MediaMonitorOutcome::Cancelled;
        }
        if crate::comfy_launcher::managed_comfyui_exited() {
            return MediaMonitorOutcome::Failed(
                "ComfyUI stopped unexpectedly while making the image or video. It may have run out of graphics memory."
                    .to_string(),
            );
        }
        if tokio::time::Instant::now() >= deadline {
            return MediaMonitorOutcome::Failed(
                "ComfyUI generation timed out waiting for output.".to_string(),
            );
        }

        let hist_res = tokio::select! {
            _ = cancel_rx.changed() => {
                if *cancel_rx.borrow() {
                    return MediaMonitorOutcome::Cancelled;
                }
                continue;
            }
            res = client.get(&history_url).send() => res,
        };

        match hist_res {
            Ok(resp) if resp.status().is_success() => {
                consecutive_history_errors = 0;
                let body: serde_json::Value = resp.json().await.unwrap_or_default();
                if let Some(entry) = body.get(prompt_id) {
                    if let Some(raw_err) = extract_comfyui_history_error(entry) {
                        return MediaMonitorOutcome::Failed(translate_comfyui_error(&raw_err));
                    }
                    if let Some((filename, subfolder, file_type)) =
                        extract_comfyui_history_output(entry)
                    {
                        registry.set_state(job_id, "running", "Saving output to workspace");
                        let view_url = format!(
                            "{comfyui_base}/view?filename={}&subfolder={}&type={}",
                            utf8_percent_encode(&filename, NON_ALPHANUMERIC),
                            utf8_percent_encode(&subfolder, NON_ALPHANUMERIC),
                            utf8_percent_encode(&file_type, NON_ALPHANUMERIC),
                        );
                        let view_res = tokio::select! {
                            _ = cancel_rx.changed() => {
                                if *cancel_rx.borrow() {
                                    return MediaMonitorOutcome::Cancelled;
                                }
                                continue;
                            }
                            res = client.get(&view_url).send() => res,
                        };
                        let resp = match view_res {
                            Ok(r) if r.status().is_success() => r,
                            Ok(r) => {
                                return MediaMonitorOutcome::Failed(format!(
                                    "ComfyUI finished, but downloading the output file failed (HTTP {}).",
                                    r.status().as_u16()
                                ));
                            }
                            Err(e) => {
                                return MediaMonitorOutcome::Failed(format!(
                                    "ComfyUI finished, but downloading the output file failed: {e}"
                                ));
                            }
                        };
                        let bytes = match resp.bytes().await {
                            Ok(b) => b,
                            Err(e) => {
                                return MediaMonitorOutcome::Failed(format!(
                                    "Could not read generated output bytes from ComfyUI: {e}"
                                ));
                            }
                        };
                        let media_dir = workspace.join("media");
                        if let Err(e) = tokio::fs::create_dir_all(&media_dir).await {
                            return MediaMonitorOutcome::Failed(format!(
                                "Could not create workspace media folder: {e}"
                            ));
                        }
                        let safe_name = sanitize_output_filename(&filename, category);
                        let dest_path = media_dir.join(&safe_name);
                        if let Err(e) = tokio::fs::write(&dest_path, &bytes).await {
                            return MediaMonitorOutcome::Failed(format!(
                                "Could not save generated output to workspace: {e}"
                            ));
                        }
                        return MediaMonitorOutcome::Completed {
                            workspace_path: format!("media/{safe_name}"),
                            output_filename: safe_name,
                            output_bytes: bytes.len() as u64,
                        };
                    }
                    let completed = entry
                        .get("status")
                        .and_then(|s| s.get("completed"))
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    if completed {
                        return MediaMonitorOutcome::Failed(
                            "ComfyUI finished the workflow, but no image or video output was produced."
                                .to_string(),
                        );
                    }
                }
            }
            Ok(_) | Err(_) => {
                consecutive_history_errors += 1;
                if crate::comfy_launcher::managed_comfyui_exited() || consecutive_history_errors >= 3
                {
                    return MediaMonitorOutcome::Failed(
                        "ComfyUI stopped unexpectedly while making the image or video. It may have run out of graphics memory."
                            .to_string(),
                    );
                }
            }
        }

        // Check /queue while waiting to reflect queued vs running accurately.
        if let Ok(q_resp) = client.get(&queue_url).send().await {
            if q_resp.status().is_success() {
                if let Ok(q_val) = q_resp.json::<serde_json::Value>().await {
                    if queue_contains_prompt(&q_val, "queue_running", prompt_id) {
                        registry.set_state(job_id, "running", "Generating in ComfyUI");
                    } else if queue_contains_prompt(&q_val, "queue_pending", prompt_id) {
                        registry.set_state(job_id, "queued", "Queued in ComfyUI");
                    }
                }
            }
        }

        tokio::select! {
            _ = cancel_rx.changed() => {
                if *cancel_rx.borrow() {
                    return MediaMonitorOutcome::Cancelled;
                }
            }
            _ = tokio::time::sleep(poll_interval) => {}
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn monitor_media_job(
    registry: Arc<MediaJobRegistry>,
    job_id: String,
    category: ModelCategory,
    comfyui_base: String,
    prompt_id: String,
    workspace: PathBuf,
    poll_interval: Duration,
    mut cancel_rx: tokio::sync::watch::Receiver<bool>,
) {
    let outcome = run_media_poll_and_fetch(
        &registry,
        &job_id,
        category,
        &comfyui_base,
        &prompt_id,
        &workspace,
        poll_interval,
        &mut cancel_rx,
    )
    .await;

    // Best-effort cleanup: free ComfyUI models/VRAM afterward so Ollama has room again.
    if free_comfyui_memory(&comfyui_base).await {
        registry.set_freed_comfyui(&job_id, true);
    }
    crate::comfy_launcher::touch_managed_comfyui();

    match outcome {
        MediaMonitorOutcome::Completed {
            workspace_path,
            output_filename,
            output_bytes,
        } => {
            registry.finish_completed(&job_id, workspace_path, output_filename, output_bytes);
        }
        MediaMonitorOutcome::Failed(err) => {
            registry.finish_failed(&job_id, err);
        }
        MediaMonitorOutcome::Cancelled => {
            registry.clear_active(&job_id);
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct MediaGenerateRequest {
    pub category: ModelCategory,
    pub prompt: String,
    #[serde(default)]
    pub negative_prompt: String,
    #[serde(default)]
    pub model_id: Option<String>,
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub height: Option<u32>,
    #[serde(default)]
    pub length: Option<u32>,
    #[serde(default)]
    pub duration_secs: Option<u32>,
    #[serde(default)]
    pub steps: Option<u32>,
    #[serde(default)]
    pub seed: Option<u64>,
    #[serde(default)]
    pub private: bool,
    #[serde(default)]
    pub privacy: Option<PrivacyLevel>,
    #[serde(default)]
    pub override_mode: Option<RouteOverride>,
    #[serde(default)]
    pub free_cloud_available: bool,
    #[serde(default)]
    pub paid_cloud_available: bool,
    #[serde(default)]
    pub hardware: Option<HardwareOverrideInput>,
    #[serde(default)]
    pub session: Option<String>,
    #[serde(default)]
    pub agent_id: Option<String>,
    /// Set only after the user picked "use paid online" on the in-chat choice card.
    /// Without it, a request that could only run on a paid service returns the
    /// choice card instead of queueing a paid approval.
    #[serde(default)]
    pub paid_choice_confirmed: bool,
    pub custom_workflow: Option<String>,
    #[serde(default)]
    pub custom_workflow_path: Option<String>,
    #[serde(default)]
    pub prompt_node_id: Option<String>,
    #[serde(default)]
    pub prompt_input_key: Option<String>,
    #[serde(default)]
    pub negative_node_id: Option<String>,
    #[serde(default)]
    pub negative_input_key: Option<String>,
    #[serde(default)]
    pub seed_node_id: Option<String>,
    #[serde(default)]
    pub seed_input_key: Option<String>,
    #[serde(default)]
    pub cloud_provider: Option<String>,
}

fn resolve_custom_workflow_input(
    prefs: &LocalModelsPrefs,
    req: &MediaGenerateRequest,
) -> Result<Option<(String, PathBuf, CustomWorkflowMapping)>, String> {
    let explicit_path = req
        .custom_workflow_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let custom_ref = req
        .custom_workflow
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let (label, path_str, saved_mapping) = if let Some(path) = explicit_path {
        let name = custom_ref
            .map(ToString::to_string)
            .unwrap_or_else(|| {
                Path::new(path)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("custom-workflow")
                    .to_string()
            });
        (name, path.to_string(), CustomWorkflowMapping::default())
    } else if let Some(wf_ref) = custom_ref {
        if let Some(saved) = prefs
            .custom_workflows
            .iter()
            .find(|w| w.name.eq_ignore_ascii_case(wf_ref))
        {
            let m = CustomWorkflowMapping {
                prompt_node_id: saved.prompt_node_id.clone(),
                prompt_input_key: saved.prompt_input_key.clone(),
                negative_node_id: saved.negative_node_id.clone(),
                negative_input_key: saved.negative_input_key.clone(),
                seed_node_id: saved.seed_node_id.clone(),
                seed_input_key: saved.seed_input_key.clone(),
            };
            (saved.name.clone(), saved.workflow_path.clone(), m)
        } else if Path::new(wf_ref).is_file() {
            let name = Path::new(wf_ref)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("custom-workflow")
                .to_string();
            (name, wf_ref.to_string(), CustomWorkflowMapping::default())
        } else {
            return Err(format!(
                "Custom workflow '{wf_ref}' was not found. Save it first or pass a valid workflow JSON path."
            ));
        }
    } else {
        return Ok(None);
    };

    let mapping = CustomWorkflowMapping {
        prompt_node_id: req.prompt_node_id.clone().or(saved_mapping.prompt_node_id),
        prompt_input_key: req
            .prompt_input_key
            .clone()
            .or(saved_mapping.prompt_input_key),
        negative_node_id: req
            .negative_node_id
            .clone()
            .or(saved_mapping.negative_node_id),
        negative_input_key: req
            .negative_input_key
            .clone()
            .or(saved_mapping.negative_input_key),
        seed_node_id: req.seed_node_id.clone().or(saved_mapping.seed_node_id),
        seed_input_key: req.seed_input_key.clone().or(saved_mapping.seed_input_key),
    };

    let path = PathBuf::from(&path_str);
    if !path.is_file() {
        return Err(format!(
            "Custom workflow file '{}' does not exist on this PC.",
            path.display()
        ));
    }
    Ok(Some((format!("custom:{label}"), path, mapping)))
}

fn load_custom_workflow_json(path: &Path) -> Result<serde_json::Value, String> {
    let meta = fs::metadata(path)
        .map_err(|e| format!("Could not read custom workflow '{}': {e}", path.display()))?;
    if meta.len() > 2 * 1024 * 1024 {
        return Err("Custom workflow JSON file is too large (max 2 MB).".to_string());
    }
    let raw = fs::read_to_string(path)
        .map_err(|e| format!("Could not read custom workflow '{}': {e}", path.display()))?;
    serde_json::from_str::<serde_json::Value>(&raw)
        .map_err(|e| format!("Custom workflow '{}' is not valid JSON: {e}", path.display()))
}

fn resolve_session_workspace(state: &DashboardState, session: Option<&str>) -> PathBuf {
    let session_id = session
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| state.kernel.default_session());
    state
        .kernel
        .session(session_id)
        .map(|s| s.vfs.workspace().to_path_buf())
        .unwrap_or_else(|_| state.kernel.config().home.join("workspace"))
}

fn auto_pick_custom_workflow(
    prefs: &LocalModelsPrefs,
    category: ModelCategory,
    home: &Path,
    comfyui_dir_override: Option<&Path>,
) -> Option<(String, PathBuf, CustomWorkflowMapping)> {
    // Check if any catalog ComfyUI model for this category is installed.
    let comfy_dir = comfyui_dir_override
        .map(Path::to_path_buf)
        .or_else(|| discover_comfyui_dir(home));
    let any_catalog_installed = comfy_dir.as_deref().is_some_and(|dir| {
        catalog().iter().any(|m| {
            m.category == category
                && m.runtime == ModelRuntime::Comfyui
                && comfyui_model_installed(dir, m)
        })
    });
    if any_catalog_installed {
        return None;
    }

    // No catalog model for `category` is installed: pick the first saved CustomComfyWorkflow
    // matching `category` whose file exists.
    let saved = prefs
        .custom_workflows
        .iter()
        .find(|w| w.category == category && Path::new(&w.workflow_path).is_file())?;
    let mapping = CustomWorkflowMapping {
        prompt_node_id: saved.prompt_node_id.clone(),
        prompt_input_key: saved.prompt_input_key.clone(),
        negative_node_id: saved.negative_node_id.clone(),
        negative_input_key: saved.negative_input_key.clone(),
        seed_node_id: saved.seed_node_id.clone(),
        seed_input_key: saved.seed_input_key.clone(),
    };
    Some((
        format!("custom:{}", saved.name),
        PathBuf::from(&saved.workflow_path),
        mapping,
    ))
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn execute_media_generate_with(
    state: &DashboardState,
    req: MediaGenerateRequest,
    ollama_base: &str,
    comfyui_base: &str,
    workspace: PathBuf,
    comfyui_dir_override: Option<PathBuf>,
    registry: Arc<MediaJobRegistry>,
    poll_interval: Duration,
    wait_for_completion: bool,
) -> (StatusCode, serde_json::Value) {
    execute_media_generate_with_cloud_opts(
        state,
        req,
        ollama_base,
        comfyui_base,
        workspace,
        comfyui_dir_override,
        registry,
        poll_interval,
        wait_for_completion,
        None,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn execute_media_generate_with_cloud_opts(
    state: &DashboardState,
    req: MediaGenerateRequest,
    ollama_base: &str,
    comfyui_base: &str,
    workspace: PathBuf,
    comfyui_dir_override: Option<PathBuf>,
    registry: Arc<MediaJobRegistry>,
    poll_interval: Duration,
    wait_for_completion: bool,
    cloud_opts: Option<crate::cloud_media::CloudMediaTestOptions>,
) -> (StatusCode, serde_json::Value) {
    if !matches!(req.category, ModelCategory::Image | ModelCategory::Video) {
        return (
            StatusCode::BAD_REQUEST,
            json!({
                "ok": false,
                "error": "Media generation supports 'image' or 'video' categories only."
            }),
        );
    }
    if req.prompt.trim().is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            json!({
                "ok": false,
                "error": "Prompt cannot be empty."
            }),
        );
    }

    let home = state.kernel.config().home.clone();
    let prefs = load_prefs(&home);
    let has_explicit_custom_wf = req
        .custom_workflow
        .as_deref()
        .map(str::trim)
        .is_some_and(|s| !s.is_empty())
        || req
            .custom_workflow_path
            .as_deref()
            .map(str::trim)
            .is_some_and(|s| !s.is_empty());

    let mut custom_wf = match resolve_custom_workflow_input(&prefs, &req) {
        Ok(v) => v,
        Err(msg) => {
            return (
                StatusCode::BAD_REQUEST,
                json!({
                    "ok": false,
                    "error": msg,
                }),
            );
        }
    };

    let hw = match req.hardware {
        Some(ref h) => HardwareProfile::from_specs(
            h.gpu_name.clone(),
            h.gpu_vendor.clone(),
            h.vram_mb,
            h.ram_mb,
            h.free_disk_mb,
        ),
        None => {
            let home_for_hw = home.clone();
            tokio::task::spawn_blocking(move || detect_hardware(&home_for_hw))
                .await
                .unwrap_or_else(|_| HardwareProfile::from_specs(None, "none", 0, 0, 0))
        }
    };

    // Privacy check: treat explicit private flags OR prompts containing obvious secrets/SSNs
    // (even from non-private agents) as strictly private so they NEVER leave this PC.
    let sensitive_prompt_kind = crate::cloud_media::prompt_contains_sensitive_data(&req.prompt);
    let contains_stored_secret =
        crate::cloud_media::prompt_contains_stored_secret(&home, &req.prompt);
    let privacy = if req.private
        || req.privacy == Some(PrivacyLevel::Private)
        || sensitive_prompt_kind.is_some()
        || contains_stored_secret
    {
        PrivacyLevel::Private
    } else {
        req.privacy.unwrap_or(PrivacyLevel::Public)
    };
    let privacy_block_reason = if let Some(kind) = sensitive_prompt_kind {
        format!(
            "This prompt appears to contain sensitive data ({kind}), so OSminiAI blocked it from cloud media providers."
        )
    } else if contains_stored_secret {
        "This prompt contains a saved OSminiAI secret, so OSminiAI blocked it from cloud media providers."
            .to_string()
    } else {
        blocked_privacy_message(req.category)
    };

    let override_mode = req.override_mode.unwrap_or(prefs.override_mode);
    let explicit_cloud_provider = req
        .cloud_provider
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    // Explicit cloud provider request:
    // - ForceLocal MUST NEVER call cloud.
    // - Private / sensitive prompts MUST NEVER call cloud.
    if explicit_cloud_provider.is_some() {
        if override_mode == RouteOverride::ForceLocal {
            return (
                StatusCode::CONFLICT,
                json!({
                    "ok": false,
                    "status": "local_only_override",
                    "error": "Cloud media is disabled while 'Prefer this PC' (local-only) mode is enabled. Switch to Auto or Prefer online to use cloud media.",
                }),
            );
        }
        if privacy == PrivacyLevel::Private {
            return (
                StatusCode::CONFLICT,
                json!({
                    "ok": false,
                    "status": "blocked_privacy",
                    "error": privacy_block_reason,
                }),
            );
        }
        if !req.paid_choice_confirmed
            && !state
                .kernel
                .approvals()
                .pending()
                .iter()
                .any(|a| a.kind == "paid_cloud_media")
            && cloud_would_be_paid_only(&home, &prefs, &req, cloud_opts.as_ref().map(|o| o.allow_ambient_sources).unwrap_or(!cfg!(test)))
        {
            return remember_and_return_media_choice(media_choice_response(
                &home,
                &prefs,
                &req,
                &hw,
                cloud_opts.as_ref().map(|o| o.allow_ambient_sources).unwrap_or(!cfg!(test)),
                comfyui_dir_override.as_deref(),
            ));
        }
        let allow_ambient_explicit = cloud_opts
            .as_ref()
            .map(|o| o.allow_ambient_sources)
            .unwrap_or(!cfg!(test));
        let cloud_resp = match cloud_opts {
            Some(opts) => {
                crate::cloud_media::execute_cloud_media_with(
                    &home,
                    &state.kernel.approvals(),
                    &prefs,
                    &req,
                    privacy,
                    workspace,
                    registry,
                    wait_for_completion,
                    opts,
                )
                .await
            }
            None => {
                crate::cloud_media::execute_cloud_media(
                    &home,
                    &state.kernel.approvals(),
                    &prefs,
                    &req,
                    privacy,
                    workspace,
                    registry,
                    wait_for_completion,
                )
                .await
            }
        };
        return enrich_cloud_choice_if_needed(cloud_resp, &home, &prefs, &req, &hw, allow_ambient_explicit, comfyui_dir_override.as_deref());
    }

    let allow_ambient_sources = cloud_opts
        .as_ref()
        .map(|o| o.allow_ambient_sources)
        .unwrap_or(!cfg!(test));
    let cloud_avail = crate::cloud_media::cloud_availability_for(
        &home,
        &prefs,
        req.category,
        allow_ambient_sources,
    );
    let can_fallback_to_cloud =
        cloud_avail.any() && override_mode != RouteOverride::ForceLocal && !has_explicit_custom_wf;

    // Auto-pick saved CustomComfyWorkflow when no explicit custom workflow or model_id is passed
    // and no catalog ComfyUI model for this category is installed.
    let has_explicit_model_id = req
        .model_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .is_some();
    if custom_wf.is_none() && !has_explicit_model_id && override_mode != RouteOverride::ForceCloud {
        let prefs_c = prefs.clone();
        let home_c = home.clone();
        let override_c = comfyui_dir_override.clone();
        let cat = req.category;
        custom_wf = tokio::task::spawn_blocking(move || {
            auto_pick_custom_workflow(&prefs_c, cat, &home_c, override_c.as_deref())
        })
        .await
        .unwrap_or(None);
    }

    // Next: ComfyUI workflows the user already has on this PC (saved by ComfyUI itself,
    // not registered in OSminiAI). Only when no catalog model and no saved workflow apply.
    if custom_wf.is_none()
        && !has_explicit_model_id
        && !has_explicit_custom_wf
        && override_mode != RouteOverride::ForceCloud
    {
        let prefs_c = prefs.clone();
        let home_c = home.clone();
        let override_c = comfyui_dir_override.clone();
        let cat = req.category;
        let catalog_installed = tokio::task::spawn_blocking(move || {
            let dir = override_c
                .clone()
                .or_else(|| discover_comfyui_dir(&home_c));
            let installed = dir.as_deref().is_some_and(|d| {
                catalog().iter().any(|m| {
                    m.category == cat
                        && m.runtime == ModelRuntime::Comfyui
                        && comfyui_model_installed(d, m)
                })
            });
            (installed, prefs_c.comfyui_dir.clone(), override_c)
        })
        .await
        .unwrap_or((false, None, None));
        if !catalog_installed.0 {
            custom_wf = pick_found_workflow(
                &home,
                req.category,
                catalog_installed.2.or_else(|| catalog_installed.1.clone().map(PathBuf::from)),
                comfyui_base,
                catalog_installed.1.clone().or_else(|| {
                    comfyui_dir_override.as_ref().map(|p| p.to_string_lossy().to_string())
                }),
                hw.vram_mb,
            )
            .await;
        }
    }

    let decision = route_job(
        &hw,
        &RouteRequest {
            category: req.category,
            privacy,
            override_mode,
            complexity: JobComplexity::Standard,
            paid_cloud_approved: false,
            free_cloud_available: req.free_cloud_available || cloud_avail.free,
            paid_cloud_available: req.paid_cloud_available || cloud_avail.paid,
            installed_ollama: Vec::new(),
        },
    );

    if custom_wf.is_none() {
        match decision.target {
            RouteTarget::BlockedPrivacy => {
                let err = if sensitive_prompt_kind.is_some() || contains_stored_secret {
                    privacy_block_reason.clone()
                } else {
                    decision.reason.clone()
                };
                return (
                    StatusCode::CONFLICT,
                    json!({
                        "ok": false,
                        "status": "blocked_privacy",
                        "route": decision,
                        "error": err,
                    }),
                );
            }
            RouteTarget::FreeCloud
            | RouteTarget::NeedsPaidApproval
            | RouteTarget::PaidCloud => {
                if override_mode == RouteOverride::ForceLocal {
                    return (
                        StatusCode::CONFLICT,
                        json!({
                            "ok": false,
                            "status": "local_only_override",
                            "route": decision,
                            "error": decision.reason,
                        }),
                    );
                }
                if privacy == PrivacyLevel::Private {
                    return (
                        StatusCode::CONFLICT,
                        json!({
                            "ok": false,
                            "status": "blocked_privacy",
                            "route": decision,
                            "error": privacy_block_reason,
                        }),
                    );
                }
                if cloud_avail.any() {
                    if !req.paid_choice_confirmed
                        && !state
                            .kernel
                            .approvals()
                            .pending()
                            .iter()
                            .any(|a| a.kind == "paid_cloud_media")
                        && cloud_would_be_paid_only(&home, &prefs, &req, allow_ambient_sources)
                    {
                        return remember_and_return_media_choice(media_choice_response(
                            &home,
                            &prefs,
                            &req,
                            &hw,
                            allow_ambient_sources,
                            comfyui_dir_override.as_deref(),
                        ));
                    }
                    let cloud_resp = match cloud_opts {
                        Some(opts) => {
                            crate::cloud_media::execute_cloud_media_with(
                                &home,
                                &state.kernel.approvals(),
                                &prefs,
                                &req,
                                privacy,
                                workspace,
                                registry,
                                wait_for_completion,
                                opts,
                            )
                            .await
                        }
                        None => {
                            crate::cloud_media::execute_cloud_media(
                                &home,
                                &state.kernel.approvals(),
                                &prefs,
                                &req,
                                privacy,
                                workspace,
                                registry,
                                wait_for_completion,
                            )
                            .await
                        }
                    };
                    return enrich_cloud_choice_if_needed(cloud_resp, &home, &prefs, &req, &hw, allow_ambient_sources, comfyui_dir_override.as_deref());
                }
                return (
                    StatusCode::OK,
                    json!({
                        "ok": false,
                        "status": "cloud_media_unavailable",
                        "route": decision,
                        "message": CLOUD_MEDIA_UNAVAILABLE_MSG,
                        "error": CLOUD_MEDIA_UNAVAILABLE_MSG,
                    }),
                );
            }
            RouteTarget::Local => {}
        }
    }

    // Select catalog model (when not using a user-supplied custom workflow).
    let selected_catalog_model: Option<CatalogModel> = if custom_wf.is_some() {
        None
    } else {
        match req
            .model_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(explicit) => {
                let Some(m) = find_model(explicit) else {
                    return (
                        StatusCode::BAD_REQUEST,
                        json!({
                            "ok": false,
                            "error": format!("Unknown model ID '{explicit}'.")
                        }),
                    );
                };
                if m.category != req.category || m.runtime != ModelRuntime::Comfyui {
                    return (
                        StatusCode::BAD_REQUEST,
                        json!({
                            "ok": false,
                            "error": format!(
                                "Model '{explicit}' does not match category '{}'.",
                                req.category.as_str()
                            )
                        }),
                    );
                }
                Some(m)
            }
            None => match decision.model.clone() {
                Some(m) => Some(m),
                None => {
                    if can_fallback_to_cloud {
                        if privacy == PrivacyLevel::Private {
                            return (
                                StatusCode::CONFLICT,
                                json!({
                                    "ok": false,
                                    "status": "blocked_privacy",
                                    "route": decision,
                                    "error": privacy_block_reason,
                                }),
                            );
                        }
                        if !req.paid_choice_confirmed
                            && !state
                                .kernel
                                .approvals()
                                .pending()
                                .iter()
                                .any(|a| a.kind == "paid_cloud_media")
                            && cloud_would_be_paid_only(&home, &prefs, &req, allow_ambient_sources)
                        {
                            return remember_and_return_media_choice(media_choice_response(
                                &home,
                                &prefs,
                                &req,
                                &hw,
                                allow_ambient_sources,
                                comfyui_dir_override.as_deref(),
                            ));
                        }
                        let cloud_resp = match cloud_opts {
                            Some(opts) => {
                                crate::cloud_media::execute_cloud_media_with(
                                    &home,
                                    &state.kernel.approvals(),
                                    &prefs,
                                    &req,
                                    privacy,
                                    workspace,
                                    registry,
                                    wait_for_completion,
                                    opts,
                                )
                                .await
                            }
                            None => {
                                crate::cloud_media::execute_cloud_media(
                                    &home,
                                    &state.kernel.approvals(),
                                    &prefs,
                                    &req,
                                    privacy,
                                    workspace,
                                    registry,
                                    wait_for_completion,
                                )
                                .await
                            }
                        };
                        return enrich_cloud_choice_if_needed(cloud_resp, &home, &prefs, &req, &hw, allow_ambient_sources, comfyui_dir_override.as_deref());
                    }
                    return (
                        StatusCode::CONFLICT,
                        json!({
                            "ok": false,
                            "status": "unsupported_hardware",
                            "route": decision,
                            "error": decision.reason,
                        }),
                    );
                }
            },
        }
    };

    let Ok(mut validated_comfyui) = validate_loopback_ollama_url(comfyui_base) else {
        return (
            StatusCode::BAD_REQUEST,
            json!({
                "ok": false,
                "error": "ComfyUI address must stay on this PC (loopback only)."
            }),
        );
    };

    // Guard: reject concurrent media jobs before touching ComfyUI or Ollama.
    if registry.is_busy() {
        return (
            StatusCode::CONFLICT,
            json!({
                "ok": false,
                "status": "media_busy",
                "error": "Another image or video generation is already running. Wait for it to finish or cancel it first.",
                "job": registry.status(),
            }),
        );
    }

    // Check catalog model / ComfyUI folder availability ONCE before deciding whether to auto-launch ComfyUI.
    let (discovered_comfy_dir, catalog_model_installed) = if let Some(ref model) =
        selected_catalog_model
    {
        let model_clone = model.clone();
        let home_for_dir = home.clone();
        let override_for_dir = comfyui_dir_override.clone();
        tokio::task::spawn_blocking(move || {
            let comfy_dir = override_for_dir.or_else(|| discover_comfyui_dir(&home_for_dir));
            let installed = comfy_dir
                .as_deref()
                .is_some_and(|dir| comfyui_model_installed(dir, &model_clone));
            (comfy_dir, installed)
        })
        .await
        .unwrap_or((None, false))
    } else {
        (None, true)
    };

    // Step 1: Check ComfyUI is reachable FIRST WITHOUT unloading Ollama.
    // Also detect ComfyUI Desktop running on its official port 8000 when using default 8188.
    let mut comfy_already_running = check_comfyui_reachable(&validated_comfyui).await;
    if !comfy_already_running
        && validated_comfyui == DEFAULT_COMFYUI_URL
        && crate::comfy_launcher::probe_comfyui_desktop_ready(
            crate::comfy_launcher::COMFYUI_DESKTOP_URL,
        )
        .await
    {
        validated_comfyui = crate::comfy_launcher::COMFYUI_DESKTOP_URL.to_string();
        comfy_already_running = true;
    }

    // If down, DO NOT auto-launch ComfyUI unless a catalog model for `req.category` is installed
    // OR we have a saved/explicit `CustomComfyWorkflow`!
    if !comfy_already_running {
        if custom_wf.is_none() && !catalog_model_installed {
            if can_fallback_to_cloud {
                if privacy == PrivacyLevel::Private {
                    return (
                        StatusCode::CONFLICT,
                        json!({
                            "ok": false,
                            "status": "blocked_privacy",
                            "error": privacy_block_reason,
                            "route": decision,
                        }),
                    );
                }
                if !req.paid_choice_confirmed
                    && !state
                        .kernel
                        .approvals()
                        .pending()
                        .iter()
                        .any(|a| a.kind == "paid_cloud_media")
                    && cloud_would_be_paid_only(&home, &prefs, &req, allow_ambient_sources)
                {
                    return remember_and_return_media_choice(media_choice_response(
                        &home,
                        &prefs,
                        &req,
                        &hw,
                        allow_ambient_sources,
                        comfyui_dir_override.as_deref(),
                    ));
                }
                let cloud_resp = match cloud_opts {
                    Some(opts) => {
                        crate::cloud_media::execute_cloud_media_with(
                            &home,
                            &state.kernel.approvals(),
                            &prefs,
                            &req,
                            privacy,
                            workspace,
                            registry,
                            wait_for_completion,
                            opts,
                        )
                        .await
                    }
                    None => {
                        crate::cloud_media::execute_cloud_media(
                            &home,
                            &state.kernel.approvals(),
                            &prefs,
                            &req,
                            privacy,
                            workspace,
                            registry,
                            wait_for_completion,
                        )
                        .await
                    }
                };
                return enrich_cloud_choice_if_needed(cloud_resp, &home, &prefs, &req, &hw, allow_ambient_sources, comfyui_dir_override.as_deref());
            }
            if discovered_comfy_dir.is_some() {
                let model_id = selected_catalog_model
                    .as_ref()
                    .map(|m| m.id.clone())
                    .unwrap_or_default();
                return (
                    StatusCode::BAD_REQUEST,
                    json!({
                        "ok": false,
                        "status": "model_not_installed",
                        "model_id": model_id,
                        "error": COMFYUI_MODEL_MISSING_MSG,
                        "route": decision,
                    }),
                );
            }
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                json!({
                    "ok": false,
                    "status": "comfyui_not_running",
                    "error": format!(
                        "ComfyUI is not running at {validated_comfyui} and no local ComfyUI installation with models was found. Start ComfyUI on this PC, then try again."
                    ),
                    "route": decision,
                }),
            );
        }

        if agent_defer_requested() {
            reserve_agent_local_job(&registry, &home, &req, req.category, &validated_comfyui);
        }
        let saved_dir_str = comfyui_dir_override
            .as_ref()
            .map(|p| p.to_string_lossy().to_string())
            .or_else(|| prefs.comfyui_dir.clone());
        let reg_for_start = Arc::clone(&registry);
        let cat_for_start = req.category;
        let start_result = crate::comfy_launcher::ensure_comfyui_running(
            &validated_comfyui,
            &home,
            saved_dir_str.as_deref(),
            hw.vram_mb,
            Duration::from_secs(60),
            move || {
                reg_for_start.set_phase_if_idle(cat_for_start, "Starting ComfyUI");
            },
        )
        .await;

        match start_result {
            Ok(outcome) => {
                validated_comfyui = outcome.effective_url(&validated_comfyui).to_string();
            }
            Err(start_err) => {
                registry.clear_starting_if_not_active();
                if can_fallback_to_cloud {
                    if privacy == PrivacyLevel::Private {
                        return (
                            StatusCode::CONFLICT,
                            json!({
                                "ok": false,
                                "status": "blocked_privacy",
                                "error": format!(
                                    "This job is private, so OSminiAI will never send it online, and local ComfyUI could not be started: {start_err}"
                                ),
                                "route": decision,
                            }),
                        );
                    }
                    if !req.paid_choice_confirmed
                        && !state
                            .kernel
                            .approvals()
                            .pending()
                            .iter()
                            .any(|a| a.kind == "paid_cloud_media")
                        && cloud_would_be_paid_only(&home, &prefs, &req, allow_ambient_sources)
                    {
                        return remember_and_return_media_choice(media_choice_response(
                            &home,
                            &prefs,
                            &req,
                            &hw,
                            allow_ambient_sources,
                            comfyui_dir_override.as_deref(),
                        ));
                    }
                    let cloud_resp = match cloud_opts {
                        Some(opts) => {
                            crate::cloud_media::execute_cloud_media_with(
                                &home,
                                &state.kernel.approvals(),
                                &prefs,
                                &req,
                                privacy,
                                workspace,
                                registry,
                                wait_for_completion,
                                opts,
                            )
                            .await
                        }
                        None => {
                            crate::cloud_media::execute_cloud_media(
                                &home,
                                &state.kernel.approvals(),
                                &prefs,
                                &req,
                                privacy,
                                workspace,
                                registry,
                                wait_for_completion,
                            )
                            .await
                        }
                    };
                    return enrich_cloud_choice_if_needed(cloud_resp, &home, &prefs, &req, &hw, allow_ambient_sources, comfyui_dir_override.as_deref());
                }
                return (
                    StatusCode::SERVICE_UNAVAILABLE,
                    json!({
                        "ok": false,
                        "status": "comfyui_not_running",
                        "error": format!(
                            "ComfyUI is not running at {validated_comfyui} ({start_err}). Start ComfyUI on this PC, then try again."
                        ),
                        "route": decision,
                    }),
                );
            }
        }
    }

    if agent_defer_requested() {
        reserve_agent_local_job(&registry, &home, &req, req.category, &validated_comfyui);
    }

    // Step 2: Check no Ollama run is mid-job WITHOUT unloading Ollama!
    if ACTIVE_OLLAMA_RUNS.load(Ordering::SeqCst) > 0 {
        return (
            StatusCode::CONFLICT,
            json!({
                "ok": false,
                "status": "ollama_busy",
                "error": OLLAMA_BUSY_MEDIA_MSG,
                "route": decision,
            }),
        );
    }

    // Step 3: Check catalog model files are installed (including extra_model_paths.yaml!)
    // unless using a user-supplied or auto-picked custom workflow.
    if let Some(ref model) = selected_catalog_model {
        if !catalog_model_installed {
            if can_fallback_to_cloud {
                if privacy == PrivacyLevel::Private {
                    return (
                        StatusCode::CONFLICT,
                        json!({
                            "ok": false,
                            "status": "blocked_privacy",
                            "model_id": model.id,
                            "error": "This job is private, so OSminiAI will never send it online, and the local ComfyUI model is not installed yet.",
                            "route": decision,
                        }),
                    );
                }
                if !req.paid_choice_confirmed
                    && !state
                        .kernel
                        .approvals()
                        .pending()
                        .iter()
                        .any(|a| a.kind == "paid_cloud_media")
                    && cloud_would_be_paid_only(&home, &prefs, &req, allow_ambient_sources)
                {
                    return remember_and_return_media_choice(media_choice_response(
                        &home,
                        &prefs,
                        &req,
                        &hw,
                        allow_ambient_sources,
                        comfyui_dir_override.as_deref(),
                    ));
                }
                let cloud_resp = match cloud_opts {
                    Some(opts) => {
                        crate::cloud_media::execute_cloud_media_with(
                            &home,
                            &state.kernel.approvals(),
                            &prefs,
                            &req,
                            privacy,
                            workspace,
                            registry,
                            wait_for_completion,
                            opts,
                        )
                        .await
                    }
                    None => {
                        crate::cloud_media::execute_cloud_media(
                            &home,
                            &state.kernel.approvals(),
                            &prefs,
                            &req,
                            privacy,
                            workspace,
                            registry,
                            wait_for_completion,
                        )
                        .await
                    }
                };
                return enrich_cloud_choice_if_needed(cloud_resp, &home, &prefs, &req, &hw, allow_ambient_sources, comfyui_dir_override.as_deref());
            }
            return (
                StatusCode::BAD_REQUEST,
                json!({
                    "ok": false,
                    "status": "model_not_installed",
                    "model_id": model.id,
                    "error": COMFYUI_MODEL_MISSING_MSG,
                    "route": decision,
                }),
            );
        }
    }

    // Step 4: Random seed by default & clamp parameters, then build/patch workflow.
    let seed = req.seed.unwrap_or_else(random_media_seed);
    let custom_wf = match custom_wf {
        Some((label, path, mapping)) => {
            let converted = convert_ui_workflow_file_if_needed(&home, &path, &validated_comfyui).await;
            Some((label, converted.unwrap_or(path), mapping))
        }
        None => None,
    };
    let (selected_model_id, workflow) = if let Some((label, path, mapping)) = custom_wf {
        let raw_json = match load_custom_workflow_json(&path) {
            Ok(v) => v,
            Err(msg) => {
                return (
                    StatusCode::BAD_REQUEST,
                    json!({
                        "ok": false,
                        "error": msg,
                    }),
                );
            }
        };
        let neg_opt = if req.negative_prompt.trim().is_empty() {
            None
        } else {
            Some(req.negative_prompt.as_str())
        };
        let patched = match patch_custom_workflow(&raw_json, &req.prompt, neg_opt, seed, &mapping) {
            Ok(wf) => wf,
            Err(msg) => {
                return (
                    StatusCode::BAD_REQUEST,
                    json!({
                        "ok": false,
                        "error": msg,
                    }),
                );
            }
        };
        (label, patched)
    } else {
        let model_id = selected_catalog_model
            .as_ref()
            .map(|m| m.id.clone())
            .unwrap_or_default();
        let steps = req.steps.map(clamp_steps).unwrap_or(0);
        let wf = match req.category {
            ModelCategory::Image => {
                let width = req.width.map(clamp_dimension).unwrap_or(1024);
                let height = req.height.map(clamp_dimension).unwrap_or(1024);
                build_text_to_image_workflow(
                    &model_id,
                    &req.prompt,
                    &req.negative_prompt,
                    width,
                    height,
                    steps,
                    seed,
                )
            }
            ModelCategory::Video => {
                let width = req.width.map(clamp_dimension).unwrap_or(832);
                let height = req.height.map(clamp_dimension).unwrap_or(480);
                let length = req.length.map(clamp_video_length).unwrap_or(33);
                build_text_to_video_workflow(
                    &model_id,
                    &req.prompt,
                    &req.negative_prompt,
                    width,
                    height,
                    length,
                    steps,
                    seed,
                )
            }
            ModelCategory::Coding => unreachable!(),
        };
        (model_id, wf)
    };

    // Reserve active media job slot in MediaJobRegistry.
    let (job_id, cancel_rx) =
        match registry.try_begin(req.category, selected_model_id.clone(), validated_comfyui.clone())
        {
            Ok(pair) => pair,
            Err(msg) => {
                return (
                    StatusCode::CONFLICT,
                    json!({
                        "ok": false,
                        "status": "media_busy",
                        "error": msg,
                        "job": registry.status(),
                    }),
                );
            }
        };
    registry.set_job_context(
        &job_id,
        home.clone(),
        req.agent_id.clone(),
        req.session.clone(),
    );

    // Step 5: Unload Ollama VRAM so ComfyUI has the GPU cleanly.
    let unloaded_ollama = unload_ollama_models(ollama_base).await;
    registry.set_unloaded_ollama(&job_id, unloaded_ollama.clone());

    // Step 6: Submit to ComfyUI POST /prompt.
    let client = match reqwest::Client::builder()
        .no_proxy()
        .connect_timeout(Duration::from_secs(3))
        .timeout(Duration::from_secs(15))
        .build()
    {
        Ok(c) => c,
        Err(e) => {
            let msg = format!("Could not build ComfyUI client: {e}");
            registry.finish_failed(&job_id, msg.clone());
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({
                    "ok": false,
                    "error": msg,
                    "job": registry.status(),
                }),
            );
        }
    };

    let prompt_url = format!("{validated_comfyui}/prompt");
    let comfy_resp = client
        .post(&prompt_url)
        .json(&json!({ "prompt": workflow }))
        .send()
        .await;

    let (prompt_id, comfy_body) = match comfy_resp {
        Ok(resp) if resp.status().is_success() => {
            let body: serde_json::Value = resp.json().await.unwrap_or_default();
            let pid = body["prompt_id"]
                .as_str()
                .unwrap_or_default()
                .trim()
                .to_string();
            if pid.is_empty() {
                let msg = "ComfyUI accepted the prompt but did not return a prompt_id.".to_string();
                if free_comfyui_memory(&validated_comfyui).await {
                    registry.set_freed_comfyui(&job_id, true);
                }
                registry.finish_failed(&job_id, msg.clone());
                return (
                    StatusCode::BAD_GATEWAY,
                    json!({
                        "ok": false,
                        "status": "comfyui_error",
                        "error": msg,
                        "job": registry.status(),
                        "route": decision,
                    }),
                );
            }
            (pid, body)
        }
        Ok(resp) => {
            let code = resp.status().as_u16();
            let detail = resp.text().await.unwrap_or_default();
            let msg = if detail.to_ascii_lowercase().contains("out of memory")
                || detail.to_ascii_lowercase().contains("outofmemoryerror")
                || detail.to_ascii_lowercase().contains("allocation on device")
            {
                COMFYUI_OOM_MSG.to_string()
            } else {
                format!(
                    "ComfyUI rejected the workflow (HTTP {code}): {}",
                    detail.trim()
                )
            };
            if free_comfyui_memory(&validated_comfyui).await {
                registry.set_freed_comfyui(&job_id, true);
            }
            registry.finish_failed(&job_id, msg.clone());
            return (
                StatusCode::BAD_GATEWAY,
                json!({
                    "ok": false,
                    "status": "comfyui_error",
                    "error": msg,
                    "unloaded_ollama_models": unloaded_ollama,
                    "job": registry.status(),
                    "route": decision,
                }),
            );
        }
        Err(_) => {
            let msg = format!(
                "ComfyUI stopped responding at {validated_comfyui}. Start ComfyUI on this PC, then try again."
            );
            registry.finish_failed(&job_id, msg.clone());
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                json!({
                    "ok": false,
                    "status": "comfyui_not_running",
                    "error": msg,
                    "unloaded_ollama_models": unloaded_ollama,
                    "job": registry.status(),
                    "route": decision,
                }),
            );
        }
    };

    registry.set_prompt_id(&job_id, prompt_id.clone());
    crate::comfy_launcher::touch_managed_comfyui();

    if wait_for_completion {
        monitor_media_job(
            Arc::clone(&registry),
            job_id,
            req.category,
            validated_comfyui,
            prompt_id.clone(),
            workspace,
            poll_interval,
            cancel_rx,
        )
        .await;
        let final_job = registry.status();
        let ok = final_job.status == "completed";
        let status_code = if ok || final_job.status == "cancelled" {
            StatusCode::OK
        } else {
            StatusCode::BAD_GATEWAY
        };
        return (
            status_code,
            json!({
                "ok": ok,
                "status": final_job.status,
                "job_id": final_job.job_id,
                "prompt_id": prompt_id,
                "model_id": selected_model_id,
                "category": req.category.as_str(),
                "workspace_path": final_job.workspace_path,
                "output_filename": final_job.output_filename,
                "output_bytes": final_job.output_bytes,
                "error": final_job.error,
                "unloaded_ollama_models": final_job.unloaded_ollama,
                "freed_comfyui": final_job.freed_comfyui,
                "job": final_job,
                "route": decision,
            }),
        );
    }

    let reg_bg = Arc::clone(&registry);
    let job_id_bg = job_id.clone();
    let category_bg = req.category;
    let comfy_bg = validated_comfyui;
    let prompt_id_bg = prompt_id.clone();
    let handle = tokio::spawn(async move {
        monitor_media_job(
            reg_bg,
            job_id_bg,
            category_bg,
            comfy_bg,
            prompt_id_bg,
            workspace,
            poll_interval,
            cancel_rx,
        )
        .await;
    });
    registry.set_abort_handle(&job_id, handle.abort_handle());

    let current_job = registry.status();
    let started_msg = format!(
        "Started generating {} ({}, job {}). The finished file will be attached automatically when ready.",
        req.category.as_str(),
        selected_model_id,
        current_job.job_id
    );
    (
        StatusCode::OK,
        json!({
            "ok": true,
            "status": current_job.status,
            "job_id": current_job.job_id,
            "message": started_msg,
            "prompt_id": prompt_id,
            "model_id": selected_model_id,
            "unloaded_ollama_models": unloaded_ollama,
            "workflow": workflow,
            "job": current_job,
            "route": decision,
            "comfyui_response": comfy_body,
        }),
    )
}

pub(crate) async fn submit_media_generate_with(
    state: &DashboardState,
    req: MediaGenerateRequest,
    ollama_base: &str,
    comfyui_base: &str,
) -> (StatusCode, serde_json::Value) {
    let workspace = resolve_session_workspace(state, req.session.as_deref());
    execute_media_generate_with(
        state,
        req,
        ollama_base,
        comfyui_base,
        workspace,
        None,
        Arc::clone(&MEDIA_JOBS),
        Duration::from_secs(1),
        false,
    )
    .await
}

/// Non-blocking entry point for OSminiAI's in-app `media_generate` agent tool.
/// Submits the local or cloud job in the background and returns promptly with
/// `{ok: true, job_id, status, message}` (or `{needs_paid_approval: true, approval_id, ...}`
/// when paid cloud approval is required). When the job finishes, `MediaJobRegistry`
/// appends the finished file (or error) to `agent_id`'s persisted chat history.
pub async fn run_media_generate_async(
    state: &DashboardState,
    req: MediaGenerateRequest,
    workspace: PathBuf,
) -> Result<serde_json::Value, String> {
    let home = state.kernel.config().home.clone();
    let ollama_base = configured_ollama_base(&home);
    let (signal_tx, mut signal_rx) = tokio::sync::mpsc::unbounded_channel();
    let state_bg = state.clone();
    let req_bg = req.clone();
    let ollama_bg = ollama_base.clone();
    let workspace_bg = workspace.clone();
    let bg = tokio::spawn(async move {
        AGENT_RESERVED_JOB
            .scope(std::cell::RefCell::new(None), async move {
                AGENT_MEDIA_SIGNAL
                    .scope(signal_tx, async move {
                        let result = execute_media_generate_with(
                            &state_bg,
                            req_bg,
                            &ollama_bg,
                            DEFAULT_COMFYUI_URL,
                            workspace_bg,
                            None,
                            Arc::clone(&MEDIA_JOBS),
                            Duration::from_secs(1),
                            false,
                        )
                        .await;
                        let reserved = AGENT_RESERVED_JOB
                            .try_with(|v| v.borrow().clone())
                            .ok()
                            .flatten();
                        if let Some(job_id) = reserved {
                            let failed = !(result.0.is_success()
                                && (result.1["ok"] == true || result.1["needs_paid_approval"] == true));
                            if failed {
                                let msg = result.1["error"]
                                    .as_str()
                                    .or_else(|| result.1["message"].as_str())
                                    .unwrap_or("The image or video could not be started.")
                                    .to_string();
                                MEDIA_JOBS.finish_failed(&job_id, msg);
                            }
                        }
                        result
                    })
                    .await
            })
            .await
    });

    tokio::select! {
        Some(AgentMediaSignal::LocalStarted { job_id }) = signal_rx.recv() => {
            return Ok(serde_json::json!({
                "ok": true,
                "status": "queued",
                "job_id": job_id,
                "message": "Started making it. The finished file will be attached here when it is ready.",
            }));
        }
        joined = bg => {
            let (status, body) = joined.map_err(|e| format!("Media job stopped unexpectedly: {e}"))?;
            if status.is_success() && (body["ok"] == true || body["needs_paid_approval"] == true) {
                return Ok(body);
            }
            let msg = body["error"]
                .as_str()
                .or_else(|| body["message"].as_str())
                .unwrap_or("Local media generation failed.")
                .to_string();
            return Err(msg);
        }
    }
}

/// Synchronous (awaited-to-completion) entry point for OSminiAI's `media_generate`.
/// Honors all privacy, routing, Ollama-busy, VRAM-unload, workspace copy, and
/// ComfyUI `/free` cleanup rules.
#[allow(dead_code)]
pub async fn run_media_generate_sync(
    state: &DashboardState,
    req: MediaGenerateRequest,
    workspace: PathBuf,
) -> Result<serde_json::Value, String> {
    let home = state.kernel.config().home.clone();
    let ollama_base = configured_ollama_base(&home);
    let (status, body) = execute_media_generate_with(
        state,
        req,
        &ollama_base,
        DEFAULT_COMFYUI_URL,
        workspace,
        None,
        Arc::clone(&MEDIA_JOBS),
        Duration::from_secs(1),
        true,
    )
    .await;
    if status.is_success() && (body["ok"] == true || body["needs_paid_approval"] == true) {
        Ok(body)
    } else {
        let msg = body["error"]
            .as_str()
            .or_else(|| body["message"].as_str())
            .unwrap_or("Local media generation failed.")
            .to_string();
        Err(msg)
    }
}

pub async fn api_cloud_media_providers(
    State(state): State<DashboardState>,
) -> Json<crate::cloud_media::CloudMediaProvidersResponse> {
    let home = state.kernel.config().home.clone();
    let prefs = load_prefs(&home);
    Json(crate::cloud_media::providers_response(&home, &prefs))
}

pub async fn api_cloud_media_config(
    State(state): State<DashboardState>,
    Json(update): Json<crate::cloud_media::CloudMediaConfigUpdate>,
) -> Response {
    let home = state.kernel.config().home.clone();
    match crate::cloud_media::update_cloud_media_config(&home, update) {
        Ok(resp) => Json(json!({
            "ok": true,
            "providers": resp.providers,
            "free_video_available": resp.free_video_available,
            "free_video_note": resp.free_video_note,
            "modal_gpu_note": resp.modal_gpu_note,
        }))
        .into_response(),
        Err((status, msg)) => (
            status,
            Json(json!({
                "ok": false,
                "error": msg,
            })),
        )
            .into_response(),
    }
}

pub async fn api_media_generate(
    State(state): State<DashboardState>,
    Json(req): Json<MediaGenerateRequest>,
) -> Response {
    let home = state.kernel.config().home.clone();
    let ollama_base = configured_ollama_base(&home);
    let (status, body) =
        submit_media_generate_with(&state, req, &ollama_base, DEFAULT_COMFYUI_URL).await;
    (status, Json(body)).into_response()
}

pub async fn api_media_status() -> Json<MediaJobStatus> {
    Json(MEDIA_JOBS.status())
}

#[derive(Debug, Default, Deserialize)]
pub struct MediaJobsQuery {
    pub agent_id: Option<String>,
}

pub async fn api_media_jobs(
    State(state): State<DashboardState>,
    Query(query): Query<MediaJobsQuery>,
) -> Json<serde_json::Value> {
    let home = state.kernel.config().home.clone();
    let mut jobs = load_persisted_media_jobs(&home);
    // Merge live in-memory job if it matches an active job_id in the list or has no entry yet
    // and belongs to this home (avoid leaking unrelated live jobs when home differs).
    let live = MEDIA_JOBS.status();
    if !live.job_id.is_empty() {
        if let Some(existing) = jobs.iter_mut().find(|j| j.job_id == live.job_id) {
            *existing = live;
        }
    }
    if let Some(filter_agent) = query
        .agent_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        jobs.retain(|j| j.agent_id.as_deref() == Some(filter_agent));
    }
    // Return most recent jobs first.
    jobs.reverse();
    let choices = pending_media_choices_for(
        query
            .agent_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty()),
    );
    Json(json!({ "jobs": jobs, "media_choices": choices }))
}

pub async fn api_comfyui_status(State(state): State<DashboardState>) -> Json<serde_json::Value> {
    let home = state.kernel.config().home.clone();
    let prefs = load_prefs(&home);
    let saved_dir = prefs.comfyui_dir.clone();
    let home_c = home.clone();
    let saved_c = saved_dir.clone();
    let (detected_dir, layout) = tokio::task::spawn_blocking(move || {
        if let Some(valid) =
            crate::comfy_launcher::discover_validated_comfyui(&home_c, saved_c.as_deref())
        {
            let layout_str = match valid.layout {
                crate::comfy_launcher::ComfyLayout::WindowsPortable => "windows_portable",
                crate::comfy_launcher::ComfyLayout::GitVenv => "git_venv",
            };
            (
                Some(valid.root.to_string_lossy().to_string()),
                Some(layout_str.to_string()),
            )
        } else {
            let fallback_dir =
                discover_comfyui_dir(&home_c).map(|p| p.to_string_lossy().to_string());
            (fallback_dir, None)
        }
    })
    .await
    .unwrap_or((None, None));

    let running_url = crate::comfy_launcher::probe_running_comfyui_url(DEFAULT_COMFYUI_URL).await;
    let running = running_url.is_some();
    let started_by_us = running && crate::comfy_launcher::is_managed_comfyui_running();

    Json(json!({
        "saved_dir": saved_dir,
        "detected_dir": detected_dir,
        "layout": layout,
        "running": running,
        "running_url": running_url,
        "started_by_us": started_by_us,
    }))
}

pub async fn api_list_custom_workflows(
    State(state): State<DashboardState>,
) -> Json<serde_json::Value> {
    let home = state.kernel.config().home.clone();
    let prefs = load_prefs(&home);
    Json(json!({ "workflows": prefs.custom_workflows }))
}

pub async fn api_delete_custom_workflow(
    State(state): State<DashboardState>,
    AxumPath(name): AxumPath<String>,
) -> Response {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "ok": false,
                "error": "Custom workflow name cannot be empty."
            })),
        )
            .into_response();
    }
    let home = state.kernel.config().home.clone();
    let mut prefs = load_prefs(&home);
    let before = prefs.custom_workflows.len();
    prefs
        .custom_workflows
        .retain(|w| !w.name.eq_ignore_ascii_case(trimmed));
    if prefs.custom_workflows.len() == before {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({
                "ok": false,
                "error": format!("Custom workflow '{trimmed}' not found.")
            })),
        )
            .into_response();
    }
    match save_prefs(&home, &prefs) {
        Ok(()) => Json(json!({
            "ok": true,
            "removed": trimmed,
            "workflows": prefs.custom_workflows,
        }))
        .into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({
                "ok": false,
                "error": format!("Could not remove custom workflow: {err}")
            })),
        )
            .into_response(),
    }
}

pub async fn api_media_cancel() -> Json<serde_json::Value> {
    let (cancelled, job) = MEDIA_JOBS.cancel_active().await;
    Json(json!({
        "ok": true,
        "cancelled": cancelled,
        "job": job,
    }))
}

#[derive(Debug, Clone, Deserialize)]
pub struct SetComfyUiDirRequest {
    #[serde(alias = "path")]
    pub comfyui_dir: String,
}

pub async fn api_set_comfyui_dir(
    State(state): State<DashboardState>,
    Json(req): Json<SetComfyUiDirRequest>,
) -> Response {
    let trimmed = req.comfyui_dir.trim();
    if trimmed.is_empty() || !Path::new(trimmed).is_dir() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "ok": false,
                "error": "That folder does not exist on this PC. Enter the full path to your ComfyUI folder."
            })),
        )
            .into_response();
    }
    let home = state.kernel.config().home.clone();
    let mut prefs = load_prefs(&home);
    prefs.comfyui_dir = Some(trimmed.to_string());
    match save_prefs(&home, &prefs) {
        Ok(()) => Json(json!({
            "ok": true,
            "comfyui_dir": trimmed,
            "message": "Saved ComfyUI folder."
        }))
        .into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({
                "ok": false,
                "error": format!("Could not save ComfyUI folder: {err}")
            })),
        )
            .into_response(),
    }
}

pub async fn api_save_custom_workflow(
    State(state): State<DashboardState>,
    Json(mut wf): Json<CustomComfyWorkflow>,
) -> Response {
    wf.name = wf.name.trim().to_string();
    wf.workflow_path = wf.workflow_path.trim().to_string();
    if wf.name.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "ok": false,
                "error": "Custom workflow name cannot be empty."
            })),
        )
            .into_response();
    }
    if !matches!(wf.category, ModelCategory::Image | ModelCategory::Video) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "ok": false,
                "error": "Custom workflow category must be 'image' or 'video'."
            })),
        )
            .into_response();
    }
    let path = Path::new(&wf.workflow_path);
    if wf.workflow_path.is_empty() || !path.is_file() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "ok": false,
                "error": "Custom workflow JSON file does not exist on this PC."
            })),
        )
            .into_response();
    }
    if let Err(err) = load_custom_workflow_json(path).and_then(|v| unwrap_comfy_prompt_graph(&v)) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "ok": false,
                "error": err
            })),
        )
            .into_response();
    }

    let home = state.kernel.config().home.clone();
    let mut prefs = load_prefs(&home);
    if let Some(existing) = prefs
        .custom_workflows
        .iter_mut()
        .find(|w| w.name.eq_ignore_ascii_case(&wf.name))
    {
        *existing = wf.clone();
    } else {
        prefs.custom_workflows.push(wf.clone());
    }
    match save_prefs(&home, &prefs) {
        Ok(()) => Json(json!({
            "ok": true,
            "workflow": wf,
            "custom_workflows": prefs.custom_workflows,
            "message": "Saved custom ComfyUI workflow."
        }))
        .into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({
                "ok": false,
                "error": format!("Could not save custom workflow: {err}")
            })),
        )
            .into_response(),
    }
}

pub async fn api_sample_workflows() -> Json<serde_json::Value> {
    Json(json!({
        "text_to_image": {
            "z_image_turbo_int8": build_text_to_image_workflow(
                "image-z-image-turbo-int8",
                "a clean studio photograph of a ceramic coffee mug on a wooden desk, natural morning light",
                "",
                1024,
                1024,
                8,
                42
            ),
            "flux1_schnell_fp8": build_text_to_image_workflow(
                "image-flux1-schnell-fp8",
                "a clean studio photograph of a ceramic coffee mug on a wooden desk, natural morning light",
                "",
                1024,
                1024,
                4,
                42
            ),
            "flux1_schnell_full": build_text_to_image_workflow(
                "image-flux1-schnell-full",
                "a clean studio photograph of a ceramic coffee mug on a wooden desk, natural morning light",
                "",
                1024,
                1024,
                4,
                42
            )
        },
        "text_to_video": {
            "wan21_1_3b_fp16": build_text_to_video_workflow(
                "video-wan21-1.3b-fp16",
                "gentle ocean waves rolling onto a quiet sandy beach at sunrise, smooth camera motion",
                "flicker, distorted, watermark",
                832,
                480,
                33,
                20,
                42
            ),
            "wan21_1_3b_bf16": build_text_to_video_workflow(
                "video-wan21-1.3b-bf16",
                "gentle ocean waves rolling onto a quiet sandy beach at sunrise, smooth camera motion",
                "flicker, distorted, watermark",
                832,
                480,
                33,
                20,
                42
            ),
            "wan21_14b_fp8": build_text_to_video_workflow(
                "video-wan21-14b-fp8",
                "gentle ocean waves rolling onto a quiet sandy beach at sunrise, smooth camera motion",
                "flicker, distorted, watermark",
                832,
                480,
                33,
                20,
                42
            )
        }
    }))
}

// ---------------------------------------------------------------------------
// Axum HTTP handlers
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize)]
pub struct RecommendationsQuery {
    pub sim_vram_mb: Option<u64>,
    pub sim_ram_mb: Option<u64>,
    pub sim_gpu: Option<String>,
    pub sim_vendor: Option<String>,
    pub sim_disk_mb: Option<u64>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct HardwareOverrideInput {
    #[serde(default)]
    pub gpu_name: Option<String>,
    #[serde(default)]
    pub gpu_vendor: String,
    #[serde(default)]
    pub vram_mb: u64,
    #[serde(default)]
    pub ram_mb: u64,
    #[serde(default)]
    pub free_disk_mb: u64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct RouteApiRequest {
    #[serde(default)]
    pub hardware: Option<HardwareOverrideInput>,
    pub category: ModelCategory,
    #[serde(default)]
    pub privacy: PrivacyLevel,
    #[serde(default)]
    pub override_mode: Option<RouteOverride>,
    #[serde(default)]
    pub complexity: JobComplexity,
    #[serde(default)]
    pub paid_cloud_approved: bool,
    #[serde(default)]
    pub free_cloud_available: bool,
    #[serde(default)]
    pub paid_cloud_available: bool,
    #[serde(default)]
    pub installed_ollama: Option<Vec<String>>,
}

pub async fn api_recommendations(
    State(state): State<DashboardState>,
    headers: HeaderMap,
    Query(query): Query<RecommendationsQuery>,
) -> Json<RecommendationsResponse> {
    let home = state.kernel.config().home.clone();
    let ollama_base = configured_ollama_base(&home);
    let has_sim = localhost_request(&headers)
        && (query.sim_vram_mb.is_some()
            || query.sim_ram_mb.is_some()
            || query.sim_gpu.is_some()
            || query.sim_disk_mb.is_some());

    let (hw, (ollama_running, installed_ollama)) = if has_sim {
        let sim_hw = HardwareProfile::from_specs(
            query.sim_gpu,
            query.sim_vendor.unwrap_or_default(),
            query.sim_vram_mb.unwrap_or(0),
            query.sim_ram_mb.unwrap_or(16384),
            query.sim_disk_mb.unwrap_or(51200),
        );
        let probe = probe_ollama_tags(&ollama_base).await;
        (sim_hw, probe)
    } else {
        let home_for_hw = home.clone();
        tokio::join!(
            async move {
                tokio::task::spawn_blocking(move || detect_hardware(&home_for_hw))
                    .await
                    .unwrap_or_else(|_| HardwareProfile::from_specs(None, "none", 0, 0, 0))
            },
            probe_ollama_tags(&ollama_base),
        )
    };
    let prefs = load_prefs(&home);
    let mut recs = recommend_for_hardware(&hw, &installed_ollama);
    recs.override_mode = prefs.override_mode;
    recs.ollama_running = ollama_running;
    if let Some(comfy_dir) = discover_comfyui_dir(&home) {
        if let Some(ref model) = recs.image.recommended {
            if comfyui_model_installed(&comfy_dir, model) {
                recs.image.installed = true;
            }
        }
        if let Some(ref model) = recs.video.recommended {
            if comfyui_model_installed(&comfy_dir, model) {
                recs.video.installed = true;
            }
        }
    }
    Json(recs)
}

pub async fn api_route(
    State(state): State<DashboardState>,
    Json(body): Json<RouteApiRequest>,
) -> Json<RouteDecision> {
    let home = state.kernel.config().home.clone();
    let hw = match body.hardware {
        Some(h) => HardwareProfile::from_specs(
            h.gpu_name,
            h.gpu_vendor,
            h.vram_mb,
            h.ram_mb,
            h.free_disk_mb,
        ),
        None => {
            let home_for_hw = home.clone();
            tokio::task::spawn_blocking(move || detect_hardware(&home_for_hw))
                .await
                .unwrap_or_else(|_| HardwareProfile::from_specs(None, "none", 0, 0, 0))
        }
    };
    let installed_ollama = match body.installed_ollama {
        Some(list) => list,
        None => probe_ollama_tags(&configured_ollama_base(&home)).await.1,
    };
    let override_mode = body
        .override_mode
        .unwrap_or_else(|| load_prefs(&home).override_mode);
    let req = RouteRequest {
        category: body.category,
        privacy: body.privacy,
        override_mode,
        complexity: body.complexity,
        paid_cloud_approved: body.paid_cloud_approved,
        free_cloud_available: body.free_cloud_available,
        paid_cloud_available: body.paid_cloud_available,
        installed_ollama,
    };
    Json(route_job(&hw, &req))
}

#[derive(Debug, Clone, Deserialize)]
pub struct PrefsUpdateRequest {
    #[serde(default)]
    pub override_mode: Option<RouteOverride>,
    #[serde(default)]
    pub comfyui_dir: Option<String>,
}

pub async fn api_prefs(
    State(state): State<DashboardState>,
    Json(update): Json<PrefsUpdateRequest>,
) -> Response {
    let home = state.kernel.config().home.clone();
    let mut prefs = load_prefs(&home);
    if let Some(mode) = update.override_mode {
        prefs.override_mode = mode;
    }
    if let Some(dir) = update.comfyui_dir {
        let trimmed = dir.trim();
        if trimmed.is_empty() {
            prefs.comfyui_dir = None;
        } else {
            prefs.comfyui_dir = Some(trimmed.to_string());
        }
    }
    match save_prefs(&home, &prefs) {
        Ok(()) => Json(json!({
            "ok": true,
            "override_mode": prefs.override_mode,
            "comfyui_dir": prefs.comfyui_dir,
            "message": "Saved routing preference."
        }))
        .into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({
                "ok": false,
                "error": format!("Could not save routing preference: {err}")
            })),
        )
            .into_response(),
    }
}

pub async fn api_install(
    State(state): State<DashboardState>,
    Json(req): Json<InstallRequest>,
) -> Response {
    let home = state.kernel.config().home.clone();
    match install_model(&home, req).await {
        Ok(resp) => Json(resp).into_response(),
        Err((status, msg)) => (status, Json(json!({ "ok": false, "error": msg }))).into_response(),
    }
}

pub async fn api_install_status() -> Json<InstallJobStatus> {
    Json(INSTALL_JOBS.status())
}

pub async fn api_install_cancel() -> Json<serde_json::Value> {
    let (cancelled, status) = INSTALL_JOBS.cancel();
    Json(json!({
        "ok": true,
        "cancelled": cancelled,
        "job": status,
    }))
}

// ---------------------------------------------------------------------------
// Unit & integration tests
// ---------------------------------------------------------------------------

include!("found_workflows.rs");

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex as StdMutex;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    static MEDIA_OLLAMA_TEST_MUTEX: LazyLock<tokio::sync::Mutex<()>> =
        LazyLock::new(|| tokio::sync::Mutex::new(()));

    fn base_media_req(category: ModelCategory, prompt: &str) -> MediaGenerateRequest {
        MediaGenerateRequest {
            paid_choice_confirmed: false,
            category,
            prompt: prompt.to_string(),
            negative_prompt: String::new(),
            model_id: None,
            width: None,
            height: None,
            length: None,
            duration_secs: None,
            steps: None,
            seed: None,
            private: false,
            privacy: Some(PrivacyLevel::Public),
            override_mode: Some(RouteOverride::Auto),
            free_cloud_available: false,
            paid_cloud_available: false,
            hardware: None,
            session: None,
            agent_id: None,
            custom_workflow: None,
            custom_workflow_path: None,
            prompt_node_id: None,
            prompt_input_key: None,
            negative_node_id: None,
            negative_input_key: None,
            seed_node_id: None,
            seed_input_key: None,
            cloud_provider: None,
        }
    }

    fn hw_for_vram_ram(vram_mb: u64, ram_mb: u64, free_disk_mb: u64) -> HardwareProfile {
        let (name, vendor) = if vram_mb == 0 {
            (None, "none")
        } else {
            (Some(format!("NVIDIA Test GPU {vram_mb}MB")), "nvidia")
        };
        HardwareProfile::from_specs(name, vendor, vram_mb, ram_mb, free_disk_mb)
    }

    fn hw_for_vram(vram_mb: u64, free_disk_mb: u64) -> HardwareProfile {
        hw_for_vram_ram(vram_mb, 32 * 1024, free_disk_mb)
    }

    #[test]
    fn catalog_verified_sha256s_licenses_contexts_and_no_sana_or_gguf() {
        let items = catalog();
        assert_eq!(items.len(), 14, "expected 8 coding + 3 image + 3 video models");
        assert_eq!(
            items.iter().filter(|m| m.category == ModelCategory::Coding).count(),
            8
        );
        assert_eq!(
            items.iter().filter(|m| m.category == ModelCategory::Image).count(),
            3
        );
        assert_eq!(
            items.iter().filter(|m| m.category == ModelCategory::Video).count(),
            3
        );
        let z_img = find_model("image-z-image-turbo-int8").expect("Z-Image-Turbo INT8 in catalog");
        assert_eq!(z_img.files.len(), 3);
        assert_eq!(z_img.license, "Apache-2.0");
        assert!(find_model("coding-qwen35-0.8b").is_some());

        for model in &items {
            assert!(
                !model.id.to_ascii_lowercase().contains("sana")
                    && !model.name.to_ascii_lowercase().contains("sana"),
                "Sana must not be in catalog: {}",
                model.id
            );
            let name_lower = model.name.to_ascii_lowercase();
            let ref_lower = model.install_ref.to_ascii_lowercase();
            assert!(
                !ref_lower.contains("gguf")
                    && !name_lower.contains("gguf")
                    && !name_lower.contains("(f16)")
                    && !ref_lower.contains("f16.gguf")
                    && !name_lower.contains("f16.gguf"),
                "F16 GGUF must not be in catalog: {}",
                model.id
            );
            assert!(
                model.commercial_ok,
                "model {} must be commercial_ok",
                model.id
            );
            assert!(
                matches!(model.license.as_str(), "Apache-2.0" | "MIT"),
                "model {} has unexpected license {}",
                model.id,
                model.license
            );
            assert!(
                model.license_url.starts_with("https://"),
                "model {} missing official license_url",
                model.id
            );
            if model.category == ModelCategory::Coding {
                assert_eq!(model.runtime, ModelRuntime::Ollama);
                assert_eq!(model.kv_cache_quant.as_deref(), Some("q8_0"));
                assert_eq!(model.keep_alive.as_deref(), Some("5m"));
                assert!(model.tool_calling);
                assert!(
                    model.recommended_ctx.unwrap_or(0) >= 16384,
                    "coding model {} must have >= 16384 ctx",
                    model.id
                );
            } else {
                assert_eq!(model.runtime, ModelRuntime::Comfyui);
                assert!(
                    !model.files.is_empty(),
                    "ComfyUI model {} must list verified component files",
                    model.id
                );
                for file in &model.files {
                    assert!(
                        file.size_bytes > 0,
                        "file {} in {} must have size_bytes > 0",
                        file.name,
                        model.id
                    );
                    assert_eq!(
                        file.sha256.len(),
                        64,
                        "file {} sha256 must be 64 hex chars",
                        file.name
                    );
                    assert!(
                        file.sha256.bytes().all(|b| b.is_ascii_hexdigit()),
                        "file {} sha256 must be valid hex",
                        file.name
                    );
                    assert!(file.license_url.starts_with("https://"));
                }
            }
        }

        // Verify local-coder:9b is recognized as an installed equivalent of ornith-1.5:9b.
        let ornith = find_model("coding-ornith-9b").unwrap();
        assert_eq!(
            find_installed_ollama_match(&["local-coder:9b".to_string()], &ornith).as_deref(),
            Some("local-coder:9b")
        );
        assert_eq!(
            find_installed_ollama_match(&["ORNITH-1.5:9B-Q4_K_M".to_string()], &ornith).as_deref(),
            Some("ORNITH-1.5:9B-Q4_K_M")
        );
    }

    #[test]
    fn all_seven_vram_tiers_and_ram_aware_recommendations() {
        let disk_100gb = 100 * 1024;

        // 1. CpuOnly (and generic adapter cleanup)
        let hw0 = HardwareProfile::from_specs(
            Some("Graphics Adapter".to_string()),
            "unknown",
            0,
            16 * 1024,
            disk_100gb,
        );
        assert_eq!(hw0.tier, VramTier::CpuOnly);
        assert!(hw0.gpu_name.is_none());
        assert_eq!(hw0.gpu_vendor, "none");
        let r0 = recommend_for_hardware(&hw0, &[]);
        assert_eq!(r0.coding.recommended.as_ref().unwrap().id, "coding-qwen35-2b");
        assert!(r0.coding.runner_up.is_none());
        assert_eq!(r0.coding.recommended.as_ref().unwrap().recommended_ctx, Some(16384));
        assert!(!r0.image.supported_locally);
        assert!(r0.image.reason.contains("6 GB VRAM"));
        assert!(!r0.video.supported_locally);
        assert!(r0.kv_cache_note.contains("OLLAMA_KV_CACHE_TYPE=q8_0"));

        // 2a. Low4Gb -> Qwen3.5 4B, no image, no video
        let hw4 = hw_for_vram(4096, disk_100gb);
        let r4 = recommend_for_hardware(&hw4, &[]);
        assert_eq!(r4.coding.recommended.as_ref().unwrap().id, "coding-qwen35-4b");
        assert!(!r4.image.supported_locally);
        assert!(!r4.video.supported_locally);

        // 2b. Mid6Gb with 16 GB RAM -> Qwen3.5 4B + Z-Image-Turbo INT8, no video
        let hw6 = hw_for_vram_ram(6144, 16 * 1024, disk_100gb);
        let r6 = recommend_for_hardware(&hw6, &[]);
        assert_eq!(r6.coding.recommended.as_ref().unwrap().id, "coding-qwen35-4b");
        assert!(r6.image.supported_locally);
        assert!(r6.image.can_one_click_install);
        assert_eq!(r6.image.recommended.as_ref().unwrap().id, "image-z-image-turbo-int8");
        assert!(!r6.video.supported_locally);

        // 3. Mainstream8Gb with 16 GB RAM -> Ornith 9B + Z-Image-Turbo INT8 + Wan2.1 1.3B
        let hw8_16 = hw_for_vram_ram(8192, 16 * 1024, disk_100gb);
        let r8_16 = recommend_for_hardware(&hw8_16, &["local-coder:9b".to_string()]);
        assert_eq!(r8_16.coding.recommended.as_ref().unwrap().id, "coding-ornith-9b");
        assert!(r8_16.coding.installed);
        assert_eq!(r8_16.coding.installed_match.as_deref(), Some("local-coder:9b"));
        assert_eq!(r8_16.coding.runner_up.as_ref().unwrap().id, "coding-qwen35-9b");
        assert!(r8_16.image.supported_locally);
        assert!(r8_16.image.can_one_click_install);
        assert_eq!(r8_16.image.recommended.as_ref().unwrap().id, "image-z-image-turbo-int8");
        assert!(r8_16.image.runner_up.is_none());
        assert!(r8_16.video.supported_locally);
        assert!(r8_16.video.can_one_click_install);
        assert_eq!(r8_16.video.recommended.as_ref().unwrap().id, "video-wan21-1.3b-fp16");

        // 4. Mainstream8Gb with 24 GB RAM -> Z-Image-Turbo INT8 primary + FLUX.1-schnell FP8 runner-up
        let hw8_24 = hw_for_vram_ram(8192, 24 * 1024, disk_100gb);
        let r8_24 = recommend_for_hardware(&hw8_24, &[]);
        assert!(r8_24.image.supported_locally);
        assert_eq!(r8_24.image.recommended.as_ref().unwrap().id, "image-z-image-turbo-int8");
        assert_eq!(r8_24.image.runner_up.as_ref().unwrap().id, "image-flux1-schnell-fp8");

        // 5. Mainstream8Gb with 8 GB RAM -> neither Image nor Video supported locally
        let hw8_8 = hw_for_vram_ram(8192, 8 * 1024, disk_100gb);
        let r8_8 = recommend_for_hardware(&hw8_8, &[]);
        assert!(!r8_8.image.supported_locally);
        assert!(!r8_8.video.supported_locally);

        // 6. High12To16Gb with 16 GB RAM -> Ornith 9B + FLUX.1-schnell FP8 (Z-Image-Turbo runner-up) + Wan2.1 1.3B BF16
        let hw16 = hw_for_vram_ram(16384, 16 * 1024, disk_100gb);
        let r16 = recommend_for_hardware(&hw16, &[]);
        assert_eq!(r16.coding.recommended.as_ref().unwrap().id, "coding-ornith-9b");
        assert_eq!(r16.image.recommended.as_ref().unwrap().id, "image-flux1-schnell-fp8");
        assert_eq!(r16.image.runner_up.as_ref().unwrap().id, "image-z-image-turbo-int8");
        assert_eq!(r16.video.recommended.as_ref().unwrap().id, "video-wan21-1.3b-bf16");

        // 7. Enthusiast24Gb with 32 GB RAM
        let hw24 = hw_for_vram(24576, disk_100gb);
        let r24 = recommend_for_hardware(&hw24, &[]);
        assert_eq!(r24.coding.recommended.as_ref().unwrap().id, "coding-qwen3-coder-30b");
        assert_eq!(r24.coding.runner_up.as_ref().unwrap().id, "coding-devstral-24b");
        assert_eq!(r24.image.recommended.as_ref().unwrap().id, "image-flux1-schnell-full");
        assert_eq!(r24.video.recommended.as_ref().unwrap().id, "video-wan21-14b-fp8");

        // 8. Workstation32GbPlus with 32 GB RAM
        let hw32 = hw_for_vram(32768, disk_100gb);
        let r32 = recommend_for_hardware(&hw32, &[]);
        assert_eq!(r32.coding.recommended.as_ref().unwrap().id, "coding-ornith-35b");
        assert_eq!(r32.image.recommended.as_ref().unwrap().id, "image-flux1-schnell-full");
        assert_eq!(r32.video.recommended.as_ref().unwrap().id, "video-wan21-14b-fp8");
    }

    #[test]
    fn validate_loopback_rejects_remote_ollama_urls() {
        assert!(validate_loopback_ollama_url("http://127.0.0.1:11434").is_ok());
        assert!(validate_loopback_ollama_url("http://localhost:11434").is_ok());
        assert!(validate_loopback_ollama_url("http://[::1]:11434").is_ok());
        assert!(validate_loopback_ollama_url("http://10.0.0.5:11434").is_err());
        assert!(validate_loopback_ollama_url("https://evil.example:11434").is_err());
        assert!(validate_loopback_ollama_url("http://127.0.0.1@evil.example").is_err());
    }

    #[test]
    fn router_private_and_paid_guardrails() {
        let hw8 = hw_for_vram(8192, 100 * 1024);
        let decision = route_job(
            &hw8,
            &RouteRequest {
                category: ModelCategory::Coding,
                privacy: PrivacyLevel::Private,
                override_mode: RouteOverride::ForceCloud,
                complexity: JobComplexity::Heavy,
                paid_cloud_approved: true,
                free_cloud_available: true,
                paid_cloud_available: true,
                installed_ollama: vec!["local-coder:9b".to_string()],
            },
        );
        assert_eq!(decision.target, RouteTarget::Local);
        assert!(!decision.needs_install);
        assert_eq!(decision.installed_match.as_deref(), Some("local-coder:9b"));

        let hw4 = hw_for_vram(4096, 100 * 1024);
        let blocked = route_job(
            &hw4,
            &RouteRequest {
                category: ModelCategory::Video,
                privacy: PrivacyLevel::Private,
                override_mode: RouteOverride::ForceCloud,
                complexity: JobComplexity::Standard,
                paid_cloud_approved: true,
                free_cloud_available: true,
                paid_cloud_available: true,
                installed_ollama: vec![],
            },
        );
        assert_eq!(blocked.target, RouteTarget::BlockedPrivacy);

        let hw0 = hw_for_vram(0, 100 * 1024);
        let paid_gate = route_job(
            &hw0,
            &RouteRequest {
                category: ModelCategory::Image,
                privacy: PrivacyLevel::Public,
                override_mode: RouteOverride::Auto,
                complexity: JobComplexity::Standard,
                paid_cloud_approved: false,
                free_cloud_available: false,
                paid_cloud_available: true,
                installed_ollama: vec![],
            },
        );
        assert_eq!(paid_gate.target, RouteTarget::NeedsPaidApproval);
    }

    #[test]
    fn prefs_roundtrip_and_nvidia_smi_parse() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(load_prefs(dir.path()).override_mode, RouteOverride::Auto);
        save_prefs(
            dir.path(),
            &LocalModelsPrefs {
                override_mode: RouteOverride::ForceLocal,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(
            load_prefs(dir.path()).override_mode,
            RouteOverride::ForceLocal
        );
        let parsed = parse_nvidia_smi_line("NVIDIA GeForce RTX 3050, 8192\n").unwrap();
        assert_eq!(parsed.0, "NVIDIA GeForce RTX 3050");
        assert_eq!(parsed.1, 8192);
    }

    async fn spawn_streaming_mock_ollama(
        chunk_delay_ms: u64,
    ) -> (String, Arc<AtomicUsize>, Arc<StdMutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let pull_hits = Arc::new(AtomicUsize::new(0));
        let bodies = Arc::new(StdMutex::new(Vec::<String>::new()));
        let hits_bg = Arc::clone(&pull_hits);
        let bodies_bg = Arc::clone(&bodies);

        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let hits_req = Arc::clone(&hits_bg);
                let bodies_req = Arc::clone(&bodies_bg);
                tokio::spawn(async move {
                    let mut raw_bytes = Vec::new();
                    let mut chunk = [0u8; 2048];
                    let mut header_end: Option<usize> = None;
                    let mut content_len: usize = 0;

                    loop {
                        let n = stream.read(&mut chunk).await.unwrap_or(0);
                        if n == 0 {
                            break;
                        }
                        raw_bytes.extend_from_slice(&chunk[..n]);
                        if header_end.is_none() {
                            if let Some(pos) = raw_bytes.windows(4).position(|w| w == b"\r\n\r\n") {
                                let end = pos + 4;
                                header_end = Some(end);
                                let headers = String::from_utf8_lossy(&raw_bytes[..pos]);
                                for line in headers.lines() {
                                    if let Some((k, v)) = line.split_once(':') {
                                        if k.trim().eq_ignore_ascii_case("content-length") {
                                            content_len = v.trim().parse::<usize>().unwrap_or(0);
                                        }
                                    }
                                }
                            }
                        }
                        if let Some(end) = header_end {
                            if raw_bytes.len() >= end + content_len {
                                break;
                            }
                        }
                    }

                    let raw = String::from_utf8_lossy(&raw_bytes).to_string();
                    if raw.starts_with("GET /api/tags ") {
                        let body = r#"{"models":[]}"#;
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        );
                        let _ = stream.write_all(resp.as_bytes()).await;
                        let _ = stream.shutdown().await;
                        return;
                    }

                    if raw.starts_with("POST /api/pull ") {
                        hits_req.fetch_add(1, Ordering::SeqCst);
                        if let Some(end) = header_end {
                            let slice = &raw_bytes[end..(end + content_len).min(raw_bytes.len())];
                            bodies_req
                                .lock()
                                .unwrap()
                                .push(String::from_utf8_lossy(slice).to_string());
                        }
                        let headers = "HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n";
                        if stream.write_all(headers.as_bytes()).await.is_err() {
                            return;
                        }
                        let lines = [
                            "{\"status\":\"pulling manifest\"}\n",
                            "{\"status\":\"pulling digest\",\"total\":1000,\"completed\":400}\n",
                            "{\"status\":\"verifying sha256 digest\"}\n",
                            "{\"status\":\"success\"}\n",
                        ];
                        for line in lines {
                            let frame = format!("{:x}\r\n{}\r\n", line.len(), line);
                            if stream.write_all(frame.as_bytes()).await.is_err() {
                                return;
                            }
                            let _ = stream.flush().await;
                            if chunk_delay_ms > 0 {
                                tokio::time::sleep(Duration::from_millis(chunk_delay_ms)).await;
                            }
                        }
                        let _ = stream.write_all(b"0\r\n\r\n").await;
                        let _ = stream.shutdown().await;
                    }
                });
            }
        });

        (format!("http://{addr}"), pull_hits, bodies)
    }

    #[tokio::test]
    async fn background_pull_lifecycle_duplicate_cancel_and_missing_ollama() {
        let hw_ok = hw_for_vram(8192, 50 * 1024);

        // 1. Streaming pull lifecycle: preview -> start -> poll progress -> complete.
        let (base_url, hits, bodies) = spawn_streaming_mock_ollama(40).await;
        let reg = InstallRegistry::new();

        let preview = install_model_with_registry(
            Arc::clone(&reg),
            InstallRequest {
                model_id: "coding-ornith-9b".to_string(),
                approved: false,
            },
            &hw_ok,
            &base_url,
        )
        .await
        .unwrap();
        assert_eq!(preview.status, "needs_approval");
        assert_eq!(hits.load(Ordering::SeqCst), 0);

        let started = install_model_with_registry(
            Arc::clone(&reg),
            InstallRequest {
                model_id: "coding-ornith-9b".to_string(),
                approved: true,
            },
            &hw_ok,
            &base_url,
        )
        .await
        .unwrap();
        assert!(is_active_job_status(&started.status));
        assert!(started.job_id.is_some());

        // Duplicate pull for a DIFFERENT model is rejected with 409 Conflict.
        let dup_diff = install_model_with_registry(
            Arc::clone(&reg),
            InstallRequest {
                model_id: "coding-qwen35-4b".to_string(),
                approved: true,
            },
            &hw_ok,
            &base_url,
        )
        .await;
        assert_eq!(dup_diff.unwrap_err().0, StatusCode::CONFLICT);

        // Duplicate pull for the SAME model returns active job status without spawning a second pull.
        let dup_same = install_model_with_registry(
            Arc::clone(&reg),
            InstallRequest {
                model_id: "coding-ornith-9b".to_string(),
                approved: true,
            },
            &hw_ok,
            &base_url,
        )
        .await
        .unwrap();
        assert_eq!(dup_same.job_id, started.job_id);

        // Poll until installed.
        let mut final_status = reg.status();
        for _ in 0..80 {
            final_status = reg.status();
            if final_status.status == "installed" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert_eq!(final_status.status, "installed");
        assert_eq!(final_status.percent, Some(100));
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        let sent: serde_json::Value =
            serde_json::from_str(&bodies.lock().unwrap()[0]).unwrap();
        assert_eq!(sent["name"], "ornith-1.5:9b");
        assert_eq!(sent["stream"], true);

        // 2. Cancel stops an in-progress pull.
        let (slow_url, _, _) = spawn_streaming_mock_ollama(500).await;
        let reg_cancel = InstallRegistry::new();
        let started_slow = install_model_with_registry(
            Arc::clone(&reg_cancel),
            InstallRequest {
                model_id: "coding-ornith-9b".to_string(),
                approved: true,
            },
            &hw_ok,
            &slow_url,
        )
        .await
        .unwrap();
        assert!(is_active_job_status(&started_slow.status));
        let (was_cancelled, cancelled_status) = reg_cancel.cancel();
        assert!(was_cancelled);
        assert_eq!(cancelled_status.status, "cancelled");

        // 3. Unreachable Ollama returns ollama_missing with /v1/tools/install setup hint.
        let reg_missing = InstallRegistry::new();
        let missing = install_model_with_registry(
            Arc::clone(&reg_missing),
            InstallRequest {
                model_id: "coding-ornith-9b".to_string(),
                approved: true,
            },
            &hw_ok,
            "http://127.0.0.1:9",
        )
        .await
        .unwrap();
        assert_eq!(missing.status, "ollama_missing");
        assert!(missing.ollama_install_available);
        assert_eq!(missing.setup_endpoint.as_deref(), Some("/v1/tools/install"));
        assert_eq!(missing.setup_payload, Some(json!({"name": "ollama"})));

        // 4. Remote Ollama URL rejected even via internal helper.
        let remote_err = install_model_with_registry(
            Arc::clone(&reg_missing),
            InstallRequest {
                model_id: "coding-ornith-9b".to_string(),
                approved: true,
            },
            &hw_ok,
            "http://10.0.0.5:11434",
        )
        .await;
        assert_eq!(remote_err.unwrap_err().0, StatusCode::BAD_REQUEST);
    }

    fn sha256_bytes(data: &[u8]) -> String {
        let mut h = Sha256::new();
        h.update(data);
        hex::encode(h.finalize())
    }

    async fn spawn_mock_file_server(
        files: std::collections::HashMap<String, Vec<u8>>,
    ) -> (String, Arc<StdMutex<Vec<(String, Option<String>)>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let requests = Arc::new(StdMutex::new(Vec::<(String, Option<String>)>::new()));
        let files_arc = Arc::new(files);
        let reqs_bg = Arc::clone(&requests);

        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let files_req = Arc::clone(&files_arc);
                let reqs_req = Arc::clone(&reqs_bg);
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 2048];
                    loop {
                        let n = stream.read(&mut chunk).await.unwrap_or(0);
                        if n == 0 {
                            break;
                        }
                        buf.extend_from_slice(&chunk[..n]);
                        if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                            break;
                        }
                    }
                    let req_text = String::from_utf8_lossy(&buf);
                    let mut lines = req_text.lines();
                    let first = lines.next().unwrap_or("");
                    let path = first.split_whitespace().nth(1).unwrap_or("").to_string();
                    let mut range_hdr: Option<String> = None;
                    for line in lines {
                        if let Some((k, v)) = line.split_once(':') {
                            if k.trim().eq_ignore_ascii_case("range") {
                                range_hdr = Some(v.trim().to_string());
                            }
                        }
                    }
                    reqs_req.lock().unwrap().push((path.clone(), range_hdr.clone()));

                    let Some(payload) = files_req.get(&path) else {
                        let _ = stream
                            .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                            .await;
                        let _ = stream.shutdown().await;
                        return;
                    };

                    if let Some(range) = range_hdr {
                        if let Some(start_str) = range
                            .strip_prefix("bytes=")
                            .and_then(|s| s.strip_suffix('-'))
                        {
                            if let Ok(start) = start_str.parse::<usize>() {
                                if start < payload.len() {
                                    let slice = &payload[start..];
                                    let head = format!(
                                        "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {}-{}/{}\r\nConnection: close\r\n\r\n",
                                        slice.len(),
                                        start,
                                        payload.len() - 1,
                                        payload.len()
                                    );
                                    let _ = stream.write_all(head.as_bytes()).await;
                                    let _ = stream.write_all(slice).await;
                                    let _ = stream.shutdown().await;
                                    return;
                                }
                            }
                        }
                    }

                    let head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        payload.len()
                    );
                    let _ = stream.write_all(head.as_bytes()).await;
                    let _ = stream.write_all(payload).await;
                    let _ = stream.shutdown().await;
                });
            }
        });

        (format!("http://{addr}"), requests)
    }

    async fn wait_for_terminal_job(reg: &InstallRegistry) -> InstallJobStatus {
        for _ in 0..120 {
            let st = reg.status();
            if !is_active_job_status(&st.status) && st.status != "idle" {
                return st;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        reg.status()
    }

    fn test_comfy_model(files: Vec<ModelFile>) -> CatalogModel {
        CatalogModel {
            id: "image-test-comfy".to_string(),
            name: "Test Comfy Model".to_string(),
            category: ModelCategory::Image,
            runtime: ModelRuntime::Comfyui,
            install_ref: "Test-Org/test::model.safetensors".to_string(),
            download_gb: 0.01,
            min_vram_gb: 6.0,
            min_ram_gb: 16.0,
            recommended_ctx: None,
            kv_cache_quant: None,
            keep_alive: None,
            license: "Apache-2.0".to_string(),
            license_url: "https://huggingface.co/Test-Org/test".to_string(),
            commercial_ok: true,
            tool_calling: false,
            min_tier: VramTier::Mid6Gb,
            tested: false,
            test_only: false,
            note: None,
            equivalent_tags: vec![],
            files,
        }
    }

    #[tokio::test]
    async fn comfyui_multifile_download_resume_skip_and_corruption() {
        let diff_bytes = b"diffusion-weights-0123456789abcdef".to_vec();
        let text_bytes = b"qwen3-text-encoder-payload-abcdef0123456789".to_vec();
        let vae_bytes = b"ae-vae-weights-9876543210".to_vec();
        let ckpt_bytes = b"all-in-one-checkpoint-data".to_vec();

        let f_diff = ModelFile {
            name: "z_image_turbo_int8_convrot.safetensors".to_string(),
            repo: "Comfy-Org/z_image_turbo".to_string(),
            path: "split_files/diffusion_models/z_image_turbo_int8_convrot.safetensors".to_string(),
            size_bytes: diff_bytes.len() as u64,
            sha256: sha256_bytes(&diff_bytes),
            license: "Apache-2.0".to_string(),
            license_url: "https://huggingface.co/Tongyi-MAI/Z-Image-Turbo".to_string(),
        };
        let f_text = ModelFile {
            name: "qwen_3_4b_fp8_mixed.safetensors".to_string(),
            repo: "Comfy-Org/z_image_turbo".to_string(),
            path: "split_files/text_encoders/qwen_3_4b_fp8_mixed.safetensors".to_string(),
            size_bytes: text_bytes.len() as u64,
            sha256: sha256_bytes(&text_bytes),
            license: "Apache-2.0".to_string(),
            license_url: "https://huggingface.co/Qwen/Qwen3-4B".to_string(),
        };
        let f_vae = ModelFile {
            name: "ae.safetensors".to_string(),
            repo: "Comfy-Org/z_image_turbo".to_string(),
            path: "split_files/vae/ae.safetensors".to_string(),
            size_bytes: vae_bytes.len() as u64,
            sha256: sha256_bytes(&vae_bytes),
            license: "Apache-2.0".to_string(),
            license_url: "https://huggingface.co/black-forest-labs/FLUX.1-schnell".to_string(),
        };
        let f_ckpt = ModelFile {
            name: "flux1-schnell-fp8.safetensors".to_string(),
            repo: "Comfy-Org/flux1-schnell".to_string(),
            path: "flux1-schnell-fp8.safetensors".to_string(),
            size_bytes: ckpt_bytes.len() as u64,
            sha256: sha256_bytes(&ckpt_bytes),
            license: "Apache-2.0".to_string(),
            license_url: "https://huggingface.co/Comfy-Org/flux1-schnell".to_string(),
        };

        let mut served = std::collections::HashMap::new();
        served.insert(
            "/Comfy-Org/z_image_turbo/resolve/main/split_files/diffusion_models/z_image_turbo_int8_convrot.safetensors".to_string(),
            diff_bytes.clone(),
        );
        served.insert(
            "/Comfy-Org/z_image_turbo/resolve/main/split_files/text_encoders/qwen_3_4b_fp8_mixed.safetensors".to_string(),
            text_bytes.clone(),
        );
        served.insert(
            "/Comfy-Org/z_image_turbo/resolve/main/split_files/vae/ae.safetensors".to_string(),
            vae_bytes.clone(),
        );
        served.insert(
            "/Comfy-Org/flux1-schnell/resolve/main/flux1-schnell-fp8.safetensors".to_string(),
            ckpt_bytes.clone(),
        );
        served.insert(
            "/Comfy-Org/corrupt/resolve/main/split_files/vae/bad.safetensors".to_string(),
            b"corrupted-bytes".to_vec(),
        );

        let (base_url, requests) = spawn_mock_file_server(served).await;

        // 1. Multi-file download + SHA256 verification into correct ComfyUI subfolders.
        let comfy_dir = tempfile::tempdir().unwrap();
        let model = test_comfy_model(vec![f_diff.clone(), f_text.clone(), f_vae.clone(), f_ckpt.clone()]);
        let reg1 = InstallRegistry::new();
        let resp1 = install_comfyui_model_with(
            model.clone(),
            comfy_dir.path().to_path_buf(),
            Some(base_url.clone()),
            Arc::clone(&reg1),
        )
        .await
        .unwrap();
        assert!(is_active_job_status(&resp1.status));
        let final1 = wait_for_terminal_job(&reg1).await;
        assert_eq!(final1.status, "installed", "err={:?}", final1.error);
        assert_eq!(final1.percent, Some(100));
        assert_eq!(
            fs::read(comfy_dir.path().join("models/diffusion_models/z_image_turbo_int8_convrot.safetensors")).unwrap(),
            diff_bytes
        );
        assert_eq!(
            fs::read(comfy_dir.path().join("models/text_encoders/qwen_3_4b_fp8_mixed.safetensors")).unwrap(),
            text_bytes
        );
        assert_eq!(
            fs::read(comfy_dir.path().join("models/vae/ae.safetensors")).unwrap(),
            vae_bytes
        );
        assert_eq!(
            fs::read(comfy_dir.path().join("models/checkpoints/flux1-schnell-fp8.safetensors")).unwrap(),
            ckpt_bytes
        );

        // 2. Skipping already-present verified files makes ZERO HTTP requests.
        requests.lock().unwrap().clear();
        let reg_skip = InstallRegistry::new();
        install_comfyui_model_with(
            model.clone(),
            comfy_dir.path().to_path_buf(),
            Some(base_url.clone()),
            Arc::clone(&reg_skip),
        )
        .await
        .unwrap();
        let final_skip = wait_for_terminal_job(&reg_skip).await;
        assert_eq!(final_skip.status, "installed");
        assert!(
            requests.lock().unwrap().is_empty(),
            "already-present verified files must be skipped without HTTP requests"
        );

        // 3. Resume from an existing `.part` file using HTTP Range.
        let resume_dir = tempfile::tempdir().unwrap();
        let target_text = comfyui_file_target(resume_dir.path(), &f_text);
        fs::create_dir_all(target_text.parent().unwrap()).unwrap();
        let part_text = part_path_for(&target_text);
        let prefix_len = 12usize;
        fs::write(&part_text, &text_bytes[..prefix_len]).unwrap();
        requests.lock().unwrap().clear();

        let reg_resume = InstallRegistry::new();
        install_comfyui_model_with(
            test_comfy_model(vec![f_text.clone()]),
            resume_dir.path().to_path_buf(),
            Some(base_url.clone()),
            Arc::clone(&reg_resume),
        )
        .await
        .unwrap();
        let final_resume = wait_for_terminal_job(&reg_resume).await;
        assert_eq!(final_resume.status, "installed", "err={:?}", final_resume.error);
        assert_eq!(fs::read(&target_text).unwrap(), text_bytes);
        assert!(!part_text.exists(), ".part file should be renamed on success");
        let sent_reqs = requests.lock().unwrap().clone();
        assert_eq!(sent_reqs.len(), 1);
        assert_eq!(sent_reqs[0].1.as_deref(), Some("bytes=12-"));

        // 4. Rejecting a corrupted file whose SHA256 does not match (must NOT rename).
        let corrupt_dir = tempfile::tempdir().unwrap();
        let f_bad = ModelFile {
            name: "bad.safetensors".to_string(),
            repo: "Comfy-Org/corrupt".to_string(),
            path: "split_files/vae/bad.safetensors".to_string(),
            size_bytes: 15,
            sha256: "0000000000000000000000000000000000000000000000000000000000000000".to_string(),
            license: "Apache-2.0".to_string(),
            license_url: "https://huggingface.co/Comfy-Org/corrupt".to_string(),
        };
        let bad_dest = comfyui_file_target(corrupt_dir.path(), &f_bad);
        let reg_bad = InstallRegistry::new();
        install_comfyui_model_with(
            test_comfy_model(vec![f_bad]),
            corrupt_dir.path().to_path_buf(),
            Some(base_url),
            Arc::clone(&reg_bad),
        )
        .await
        .unwrap();
        let final_bad = wait_for_terminal_job(&reg_bad).await;
        assert_eq!(final_bad.status, "failed");
        assert!(
            final_bad
                .error
                .as_deref()
                .unwrap_or("")
                .to_ascii_lowercase()
                .contains("sha256")
        );
        assert!(
            !bad_dest.exists(),
            "corrupted file must NOT be renamed to destination"
        );
    }

    #[tokio::test]
    async fn unload_ollama_models_calls_ps_and_chat_keep_alive_zero() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let chat_bodies = Arc::new(StdMutex::new(Vec::<serde_json::Value>::new()));
        let bodies_bg = Arc::clone(&chat_bodies);

        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let bodies_req = Arc::clone(&bodies_bg);
                tokio::spawn(async move {
                    let mut raw_bytes = Vec::new();
                    let mut chunk = [0u8; 2048];
                    let mut header_end: Option<usize> = None;
                    let mut content_len: usize = 0;
                    loop {
                        let n = stream.read(&mut chunk).await.unwrap_or(0);
                        if n == 0 {
                            break;
                        }
                        raw_bytes.extend_from_slice(&chunk[..n]);
                        if header_end.is_none() {
                            if let Some(pos) = raw_bytes.windows(4).position(|w| w == b"\r\n\r\n") {
                                let end = pos + 4;
                                header_end = Some(end);
                                let headers = String::from_utf8_lossy(&raw_bytes[..pos]);
                                for line in headers.lines() {
                                    if let Some((k, v)) = line.split_once(':') {
                                        if k.trim().eq_ignore_ascii_case("content-length") {
                                            content_len = v.trim().parse::<usize>().unwrap_or(0);
                                        }
                                    }
                                }
                            }
                        }
                        if let Some(end) = header_end {
                            if raw_bytes.len() >= end + content_len {
                                break;
                            }
                        }
                    }
                    let req = String::from_utf8_lossy(&raw_bytes);
                    let resp_body = if req.starts_with("GET /api/ps ") {
                        r#"{"models":[{"name":"ornith-1.5:9b"},{"name":"qwen3.5:0.8b"}]}"#
                    } else if req.starts_with("POST /api/chat ") {
                        if let Some(end) = header_end {
                            let slice = &raw_bytes[end..(end + content_len).min(raw_bytes.len())];
                            if let Ok(v) = serde_json::from_slice::<serde_json::Value>(slice) {
                                bodies_req.lock().unwrap().push(v);
                            }
                        }
                        r#"{"done":true}"#
                    } else {
                        r#"{}"#
                    };
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        resp_body.len(),
                        resp_body
                    );
                    let _ = stream.write_all(resp.as_bytes()).await;
                    let _ = stream.shutdown().await;
                });
            }
        });

        let unloaded = unload_ollama_models(&format!("http://{addr}")).await;
        assert_eq!(unloaded, vec!["ornith-1.5:9b", "qwen3.5:0.8b"]);
        let sent = chat_bodies.lock().unwrap().clone();
        assert_eq!(sent.len(), 2);
        for (idx, expected_name) in ["ornith-1.5:9b", "qwen3.5:0.8b"].iter().enumerate() {
            assert_eq!(sent[idx]["model"], *expected_name);
            assert_eq!(sent[idx]["messages"], json!([]));
            assert_eq!(sent[idx]["keep_alive"], 0);
        }
    }

    #[derive(Clone, Copy)]
    enum MockComfyMode {
        Success,
        OomError,
        HangForCancel,
    }

    struct MockComfyLog {
        requests: Vec<(String, String)>,
        prompt_bodies: Vec<serde_json::Value>,
        free_bodies: Vec<serde_json::Value>,
        queue_delete_bodies: Vec<serde_json::Value>,
        interrupt_hits: usize,
    }

    async fn spawn_mock_comfyui(
        mode: MockComfyMode,
        output_bytes: Vec<u8>,
    ) -> (String, Arc<StdMutex<MockComfyLog>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let log = Arc::new(StdMutex::new(MockComfyLog {
            requests: Vec::new(),
            prompt_bodies: Vec::new(),
            free_bodies: Vec::new(),
            queue_delete_bodies: Vec::new(),
            interrupt_hits: 0,
        }));
        let history_polls = Arc::new(AtomicUsize::new(0));
        let log_bg = Arc::clone(&log);
        let bytes_arc = Arc::new(output_bytes);

        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let log_req = Arc::clone(&log_bg);
                let polls_req = Arc::clone(&history_polls);
                let bytes_req = Arc::clone(&bytes_arc);
                tokio::spawn(async move {
                    let mut raw_bytes = Vec::new();
                    let mut chunk = [0u8; 4096];
                    let mut header_end: Option<usize> = None;
                    let mut content_len: usize = 0;
                    loop {
                        let n = stream.read(&mut chunk).await.unwrap_or(0);
                        if n == 0 {
                            break;
                        }
                        raw_bytes.extend_from_slice(&chunk[..n]);
                        if header_end.is_none() {
                            if let Some(pos) = raw_bytes.windows(4).position(|w| w == b"\r\n\r\n") {
                                let end = pos + 4;
                                header_end = Some(end);
                                let headers = String::from_utf8_lossy(&raw_bytes[..pos]);
                                for line in headers.lines() {
                                    if let Some((k, v)) = line.split_once(':') {
                                        if k.trim().eq_ignore_ascii_case("content-length") {
                                            content_len = v.trim().parse::<usize>().unwrap_or(0);
                                        }
                                    }
                                }
                            }
                        }
                        if let Some(end) = header_end {
                            if raw_bytes.len() >= end + content_len {
                                break;
                            }
                        }
                    }

                    let req_head = String::from_utf8_lossy(
                        &raw_bytes[..header_end.unwrap_or(raw_bytes.len())],
                    );
                    let first_line = req_head.lines().next().unwrap_or("");
                    let mut parts = first_line.split_whitespace();
                    let method = parts.next().unwrap_or("").to_string();
                    let path = parts.next().unwrap_or("").to_string();
                    let body_slice = header_end
                        .map(|end| &raw_bytes[end..(end + content_len).min(raw_bytes.len())])
                        .unwrap_or(&[]);

                    log_req
                        .lock()
                        .unwrap()
                        .requests
                        .push((method.clone(), path.clone()));

                    if method == "GET" && path == "/system_stats" {
                        let body = r#"{"system":{"os":"test"}}"#;
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        );
                        let _ = stream.write_all(resp.as_bytes()).await;
                        let _ = stream.shutdown().await;
                        return;
                    }

                    if method == "POST" && path == "/prompt" {
                        if let Ok(v) = serde_json::from_slice::<serde_json::Value>(body_slice) {
                            log_req.lock().unwrap().prompt_bodies.push(v);
                        }
                        let body = r#"{"prompt_id":"pid-test-1","number":1}"#;
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        );
                        let _ = stream.write_all(resp.as_bytes()).await;
                        let _ = stream.shutdown().await;
                        return;
                    }

                    if method == "GET" && path == "/queue" {
                        let body = r#"{"queue_running":[[0,"pid-test-1"]],"queue_pending":[]}"#;
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        );
                        let _ = stream.write_all(resp.as_bytes()).await;
                        let _ = stream.shutdown().await;
                        return;
                    }

                    if method == "GET" && path.starts_with("/history/") {
                        let n = polls_req.fetch_add(1, Ordering::SeqCst);
                        let body = match mode {
                            MockComfyMode::HangForCancel => "{}".to_string(),
                            MockComfyMode::Success if n == 0 => "{}".to_string(),
                            MockComfyMode::Success => json!({
                                "pid-test-1": {
                                    "status": { "status_str": "success", "completed": true },
                                    "outputs": {
                                        "9": {
                                            "images": [
                                                { "filename": "osminiai_out_00001_.png", "subfolder": "", "type": "output" }
                                            ]
                                        }
                                    }
                                }
                            })
                            .to_string(),
                            MockComfyMode::OomError => json!({
                                "pid-test-1": {
                                    "status": {
                                        "status_str": "error",
                                        "completed": false,
                                        "messages": [
                                            ["execution_error", {
                                                "exception_type": "OutOfMemoryError",
                                                "exception_message": "CUDA out of memory. Tried to allocate 2.00 GiB (Allocation on device 0)"
                                            }]
                                        ]
                                    },
                                    "outputs": {}
                                }
                            })
                            .to_string(),
                        };
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        );
                        let _ = stream.write_all(resp.as_bytes()).await;
                        let _ = stream.shutdown().await;
                        return;
                    }

                    if method == "GET" && path.starts_with("/view?") {
                        let head = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            bytes_req.len()
                        );
                        let _ = stream.write_all(head.as_bytes()).await;
                        let _ = stream.write_all(&bytes_req).await;
                        let _ = stream.shutdown().await;
                        return;
                    }

                    if method == "POST" && path == "/free" {
                        if let Ok(v) = serde_json::from_slice::<serde_json::Value>(body_slice) {
                            log_req.lock().unwrap().free_bodies.push(v);
                        }
                        let body = "{}";
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        );
                        let _ = stream.write_all(resp.as_bytes()).await;
                        let _ = stream.shutdown().await;
                        return;
                    }

                    if method == "POST" && path == "/interrupt" {
                        log_req.lock().unwrap().interrupt_hits += 1;
                        let body = "{}";
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        );
                        let _ = stream.write_all(resp.as_bytes()).await;
                        let _ = stream.shutdown().await;
                        return;
                    }

                    if method == "POST" && path == "/queue" {
                        if let Ok(v) = serde_json::from_slice::<serde_json::Value>(body_slice) {
                            log_req.lock().unwrap().queue_delete_bodies.push(v);
                        }
                        let body = "{}";
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        );
                        let _ = stream.write_all(resp.as_bytes()).await;
                        let _ = stream.shutdown().await;
                        return;
                    }

                    let _ = stream
                        .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                        .await;
                    let _ = stream.shutdown().await;
                });
            }
        });

        (format!("http://{addr}"), log)
    }

    async fn spawn_counting_mock_ollama() -> (String, Arc<AtomicUsize>, Arc<StdMutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let paths = Arc::new(StdMutex::new(Vec::<String>::new()));
        let hits_bg = Arc::clone(&hits);
        let paths_bg = Arc::clone(&paths);

        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let hits_req = Arc::clone(&hits_bg);
                let paths_req = Arc::clone(&paths_bg);
                tokio::spawn(async move {
                    let mut raw_bytes = Vec::new();
                    let mut chunk = [0u8; 2048];
                    let mut header_end: Option<usize> = None;
                    let mut content_len: usize = 0;
                    loop {
                        let n = stream.read(&mut chunk).await.unwrap_or(0);
                        if n == 0 {
                            break;
                        }
                        raw_bytes.extend_from_slice(&chunk[..n]);
                        if header_end.is_none() {
                            if let Some(pos) = raw_bytes.windows(4).position(|w| w == b"\r\n\r\n") {
                                let end = pos + 4;
                                header_end = Some(end);
                                let headers = String::from_utf8_lossy(&raw_bytes[..pos]);
                                for line in headers.lines() {
                                    if let Some((k, v)) = line.split_once(':') {
                                        if k.trim().eq_ignore_ascii_case("content-length") {
                                            content_len = v.trim().parse::<usize>().unwrap_or(0);
                                        }
                                    }
                                }
                            }
                        }
                        if let Some(end) = header_end {
                            if raw_bytes.len() >= end + content_len {
                                break;
                            }
                        }
                    }
                    hits_req.fetch_add(1, Ordering::SeqCst);
                    let req = String::from_utf8_lossy(&raw_bytes);
                    let first = req.lines().next().unwrap_or("").to_string();
                    paths_req.lock().unwrap().push(first.clone());
                    let body = if first.starts_with("GET /api/ps ") {
                        r#"{"models":[{"name":"ornith-1.5:9b"}]}"#
                    } else {
                        r#"{"done":true}"#
                    };
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = stream.write_all(resp.as_bytes()).await;
                    let _ = stream.shutdown().await;
                });
            }
        });

        (format!("http://{addr}"), hits, paths)
    }

    fn populate_z_image_turbo_files(comfy_dir: &Path) {
        let model = find_model("image-z-image-turbo-int8").unwrap();
        for f in &model.files {
            let dest = comfyui_file_target(comfy_dir, f);
            fs::create_dir_all(dest.parent().unwrap()).unwrap();
            fs::write(&dest, b"dummy-safetensors-weights").unwrap();
        }
    }

    #[tokio::test]
    async fn workflows_privacy_and_honest_cloud_media_unavailable() {
        let _lock = MEDIA_OLLAMA_TEST_MUTEX.lock().await;

        // 1. Validate official Z-Image-Turbo workflow (ModelSamplingAuraFlow + ConditioningZeroOut + res_multistep).
        let z_wf = build_text_to_image_workflow(
            "image-z-image-turbo-int8",
            "a red fox",
            "",
            1024,
            1024,
            8,
            7,
        );
        assert_eq!(z_wf["1"]["class_type"], "UNETLoader");
        assert_eq!(
            z_wf["1"]["inputs"]["unet_name"],
            "z_image_turbo_int8_convrot.safetensors"
        );
        assert_eq!(z_wf["10"]["class_type"], "ModelSamplingAuraFlow");
        assert_eq!(z_wf["10"]["inputs"]["model"], json!(["1", 0]));
        assert_eq!(z_wf["10"]["inputs"]["shift"], 3);
        assert_eq!(z_wf["2"]["class_type"], "CLIPLoader");
        assert_eq!(z_wf["2"]["inputs"]["type"], "lumina2");
        assert_eq!(z_wf["5"]["class_type"], "ConditioningZeroOut");
        assert_eq!(z_wf["5"]["inputs"]["conditioning"], json!(["4", 0]));
        assert_eq!(z_wf["7"]["inputs"]["model"], json!(["10", 0]));
        assert_eq!(z_wf["7"]["inputs"]["steps"], 8);
        assert_eq!(z_wf["7"]["inputs"]["cfg"], 1.0);
        assert_eq!(z_wf["7"]["inputs"]["sampler_name"], "res_multistep");
        assert_eq!(z_wf["7"]["inputs"]["scheduler"], "simple");

        // When negative prompt is provided, Z-Image-Turbo uses CLIPTextEncode.
        let z_wf_neg = build_text_to_image_workflow(
            "image-z-image-turbo-int8",
            "a red fox",
            "blurry",
            1024,
            1024,
            8,
            7,
        );
        assert_eq!(z_wf_neg["5"]["class_type"], "CLIPTextEncode");
        assert_eq!(z_wf_neg["5"]["inputs"]["text"], "blurry");

        let flux_wf = build_text_to_image_workflow(
            "image-flux1-schnell-fp8",
            "a red fox",
            "",
            1024,
            1024,
            4,
            7,
        );
        assert_eq!(flux_wf["1"]["class_type"], "CheckpointLoaderSimple");
        assert_eq!(flux_wf["5"]["inputs"]["steps"], 4);

        let wan_wf = build_text_to_video_workflow(
            "video-wan21-1.3b-fp16",
            "ocean waves",
            "",
            832,
            480,
            33,
            20,
            7,
        );
        assert_eq!(wan_wf["1"]["class_type"], "UNETLoader");
        assert_eq!(wan_wf["2"]["inputs"]["type"], "wan");
        assert_eq!(wan_wf["6"]["class_type"], "EmptyHunyuanLatentVideo");
        assert_eq!(wan_wf["9"]["class_type"], "SaveAnimatedWEBP");

        // 2. Privacy enforcement & honest cloud_media_unavailable (no dead-end paid approval).
        let tmp = tempfile::tempdir().unwrap();
        let state = crate::companion::team::tests::state(tmp.path()).await;

        let mut priv_req = base_media_req(ModelCategory::Video, "private family clip");
        priv_req.private = true;
        priv_req.privacy = None;
        priv_req.override_mode = Some(RouteOverride::ForceCloud);
        priv_req.free_cloud_available = true;
        priv_req.paid_cloud_available = true;
        priv_req.hardware = Some(HardwareOverrideInput {
            gpu_name: Some("4GB GPU".to_string()),
            gpu_vendor: "nvidia".to_string(),
            vram_mb: 4096,
            ram_mb: 16384,
            free_disk_mb: 51200,
        });
        let (priv_status, priv_body) = submit_media_generate_with(
            &state,
            priv_req,
            "http://127.0.0.1:9",
            "http://127.0.0.1:9",
        )
        .await;
        assert_eq!(priv_status, StatusCode::CONFLICT);
        assert_eq!(priv_body["status"], "blocked_privacy");

        // Both PaidCloud (NeedsPaidApproval) and FreeCloud return honest cloud_media_unavailable
        // and NEVER enqueue a dead-end paid approval.
        for (cat, free_avail, paid_avail) in [
            (ModelCategory::Image, false, true),
            (ModelCategory::Image, true, false),
            (ModelCategory::Video, false, true),
            (ModelCategory::Video, true, false),
        ] {
            let mut cloud_req = base_media_req(cat, "public landscape");
            cloud_req.free_cloud_available = free_avail;
            cloud_req.paid_cloud_available = paid_avail;
            cloud_req.hardware = Some(HardwareOverrideInput {
                gpu_name: None,
                gpu_vendor: "none".to_string(),
                vram_mb: 0,
                ram_mb: 16384,
                free_disk_mb: 51200,
            });
            let (st, body) = submit_media_generate_with(
                &state,
                cloud_req,
                "http://127.0.0.1:9",
                "http://127.0.0.1:9",
            )
            .await;
            assert_eq!(st, StatusCode::OK);
            assert_eq!(body["ok"], false);
            assert_eq!(body["status"], "cloud_media_unavailable");
            assert_eq!(body["message"], CLOUD_MEDIA_UNAVAILABLE_MSG);
        }
        assert!(
            state.kernel.approvals().pending().is_empty(),
            "cloud media must NOT queue dead-end paid approvals"
        );
    }

    #[tokio::test]
    async fn media_job_lifecycle_guardrails_clamping_mock_comfyui_oom_and_cancel() {
        let _lock = MEDIA_OLLAMA_TEST_MUTEX.lock().await;
        let tmp = tempfile::tempdir().unwrap();
        let state = crate::companion::team::tests::state(tmp.path()).await;
        let workspace = tmp.path().join("ws");
        fs::create_dir_all(&workspace).unwrap();

        let hw_8gb = HardwareOverrideInput {
            gpu_name: Some("RTX 3050".to_string()),
            gpu_vendor: "nvidia".to_string(),
            vram_mb: 8192,
            ram_mb: 16384,
            free_disk_mb: 51200,
        };

        // 1. ComfyUI down -> 503 WITHOUT unloading Ollama.
        let (ollama_url, ollama_hits, _) = spawn_counting_mock_ollama().await;
        let mut down_req = base_media_req(ModelCategory::Image, "studio mug");
        down_req.private = true;
        down_req.hardware = Some(hw_8gb.clone());
        let reg1 = MediaJobRegistry::new();
        let (down_st, down_body) = execute_media_generate_with(
            &state,
            down_req,
            &ollama_url,
            "http://127.0.0.1:9",
            workspace.clone(),
            None,
            Arc::clone(&reg1),
            Duration::from_millis(15),
            false,
        )
        .await;
        assert_eq!(down_st, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(down_body["status"], "comfyui_not_running");
        assert_eq!(
            ollama_hits.load(Ordering::SeqCst),
            0,
            "ComfyUI down must NOT unload Ollama"
        );

        // 2. Active Ollama run blocks unload with 409 Conflict WITHOUT unloading Ollama.
        let (comfy_ok_url, comfy_ok_log) =
            spawn_mock_comfyui(MockComfyMode::Success, b"\x89PNG\r\n\x1a\nfake-png-bytes".to_vec())
                .await;
        let comfy_dir = tempfile::tempdir().unwrap();
        populate_z_image_turbo_files(comfy_dir.path());

        {
            let _guard = OllamaRunGuard::enter();
            assert!(ACTIVE_OLLAMA_RUNS.load(Ordering::SeqCst) >= 1);
            let mut busy_req = base_media_req(ModelCategory::Image, "studio mug");
            busy_req.hardware = Some(hw_8gb.clone());
            let (busy_st, busy_body) = execute_media_generate_with(
                &state,
                busy_req,
                &ollama_url,
                &comfy_ok_url,
                workspace.clone(),
                Some(comfy_dir.path().to_path_buf()),
                MediaJobRegistry::new(),
                Duration::from_millis(15),
                false,
            )
            .await;
            assert_eq!(busy_st, StatusCode::CONFLICT);
            assert_eq!(busy_body["status"], "ollama_busy");
            assert_eq!(busy_body["error"], OLLAMA_BUSY_MEDIA_MSG);
            assert_eq!(
                ollama_hits.load(Ordering::SeqCst),
                0,
                "active Ollama run must prevent unloading Ollama"
            );
        }

        // 3. Missing model files -> 400 Bad Request WITHOUT unloading Ollama.
        let empty_comfy_dir = tempfile::tempdir().unwrap();
        let mut missing_req = base_media_req(ModelCategory::Image, "studio mug");
        missing_req.hardware = Some(hw_8gb.clone());
        let (miss_st, miss_body) = execute_media_generate_with(
            &state,
            missing_req,
            &ollama_url,
            &comfy_ok_url,
            workspace.clone(),
            Some(empty_comfy_dir.path().to_path_buf()),
            MediaJobRegistry::new(),
            Duration::from_millis(15),
            false,
        )
        .await;
        assert_eq!(miss_st, StatusCode::BAD_REQUEST);
        assert_eq!(miss_body["status"], "model_not_installed");
        assert_eq!(miss_body["error"], COMFYUI_MODEL_MISSING_MSG);
        assert_eq!(ollama_hits.load(Ordering::SeqCst), 0);

        // 4. Clamping & random seed verification.
        assert_eq!(clamp_dimension(100), 256);
        assert_eq!(clamp_dimension(2000), 1536);
        assert_eq!(clamp_dimension(515), 512);
        assert_eq!(clamp_steps(0), 1);
        assert_eq!(clamp_steps(99), 50);
        assert_eq!(clamp_video_length(1), 9);
        assert_eq!(clamp_video_length(200), 81);
        let s1 = random_media_seed();
        let s2 = random_media_seed();
        assert!((1..=999_999_999_999).contains(&s1));
        assert!((1..=999_999_999_999).contains(&s2));
        assert_ne!(s1, s2);

        // 5. Full lifecycle: unload Ollama -> /prompt (with clamped dims/steps & random seed) ->
        //    /queue -> /history -> /view -> saved into workspace/media/<file> -> /free.
        let mut gen_req = base_media_req(ModelCategory::Image, "a ceramic coffee mug");
        gen_req.hardware = Some(hw_8gb.clone());
        gen_req.width = Some(2000); // clamped to 1536
        gen_req.height = Some(515); // clamped to 512
        gen_req.steps = Some(99); // clamped to 50
        gen_req.seed = None; // random seed
        let reg_ok = MediaJobRegistry::new();
        let (ok_st, ok_body) = execute_media_generate_with(
            &state,
            gen_req,
            &ollama_url,
            &comfy_ok_url,
            workspace.clone(),
            Some(comfy_dir.path().to_path_buf()),
            Arc::clone(&reg_ok),
            Duration::from_millis(15),
            false,
        )
        .await;
        assert_eq!(ok_st, StatusCode::OK, "body={ok_body}");
        assert_eq!(ok_body["ok"], true);
        assert_eq!(ok_body["prompt_id"], "pid-test-1");
        assert!(ollama_hits.load(Ordering::SeqCst) >= 2, "Ollama /api/ps and /api/chat must be called");

        // Poll MediaJobRegistry until terminal.
        let mut final_job = reg_ok.status();
        for _ in 0..100 {
            final_job = reg_ok.status();
            if !is_active_media_status(&final_job.status) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        assert_eq!(final_job.status, "completed", "job={final_job:?}");
        assert_eq!(
            final_job.workspace_path.as_deref(),
            Some("media/osminiai_out_00001_.png")
        );
        assert_eq!(
            final_job.output_filename.as_deref(),
            Some("osminiai_out_00001_.png")
        );
        assert_eq!(final_job.output_bytes, Some(22));
        assert_eq!(final_job.unloaded_ollama, vec!["ornith-1.5:9b".to_string()]);
        assert!(final_job.freed_comfyui, "ComfyUI /free must be called");
        assert_eq!(
            fs::read(workspace.join("media/osminiai_out_00001_.png")).unwrap(),
            b"\x89PNG\r\n\x1a\nfake-png-bytes"
        );
        {
            let log = comfy_ok_log.lock().unwrap();
            assert!(
                log.requests.iter().any(|(m, p)| m == "GET" && p == "/system_stats"),
                "expected GET /system_stats health check: {:?}",
                log.requests
            );
            assert_eq!(log.prompt_bodies.len(), 1);
            let wf = &log.prompt_bodies[0]["prompt"];
            assert_eq!(wf["6"]["inputs"]["width"], 1536);
            assert_eq!(wf["6"]["inputs"]["height"], 512);
            assert_eq!(wf["7"]["inputs"]["steps"], 50);
            let seed_used = wf["7"]["inputs"]["seed"].as_u64().unwrap();
            assert!((1..=999_999_999_999).contains(&seed_used));
            assert_eq!(log.free_bodies.len(), 1);
            assert_eq!(
                log.free_bodies[0],
                json!({"unload_models": true, "free_memory": true})
            );
        }

        // 6. OOM error translation + /free cleanup still runs.
        let (comfy_oom_url, comfy_oom_log) =
            spawn_mock_comfyui(MockComfyMode::OomError, Vec::new()).await;
        let mut oom_req = base_media_req(ModelCategory::Image, "huge image");
        oom_req.hardware = Some(hw_8gb.clone());
        let reg_oom = MediaJobRegistry::new();
        let (oom_st, oom_body) = execute_media_generate_with(
            &state,
            oom_req,
            &ollama_url,
            &comfy_oom_url,
            workspace.clone(),
            Some(comfy_dir.path().to_path_buf()),
            Arc::clone(&reg_oom),
            Duration::from_millis(15),
            true,
        )
        .await;
        assert_eq!(oom_st, StatusCode::BAD_GATEWAY);
        assert_eq!(oom_body["status"], "failed");
        assert_eq!(oom_body["error"], COMFYUI_OOM_MSG);
        assert_eq!(oom_body["freed_comfyui"], true);
        assert_eq!(comfy_oom_log.lock().unwrap().free_bodies.len(), 1);

        // 7. Cancel active media job calls POST /interrupt and POST /queue delete.
        let (comfy_hang_url, comfy_hang_log) =
            spawn_mock_comfyui(MockComfyMode::HangForCancel, Vec::new()).await;
        let mut cancel_req = base_media_req(ModelCategory::Image, "slow render");
        cancel_req.hardware = Some(hw_8gb);
        let reg_cancel = MediaJobRegistry::new();
        let (c_st, _) = execute_media_generate_with(
            &state,
            cancel_req,
            &ollama_url,
            &comfy_hang_url,
            workspace,
            Some(comfy_dir.path().to_path_buf()),
            Arc::clone(&reg_cancel),
            Duration::from_millis(50),
            false,
        )
        .await;
        assert_eq!(c_st, StatusCode::OK);
        let (was_cancelled, cancelled_job) = reg_cancel.cancel_active().await;
        assert!(was_cancelled);
        assert_eq!(cancelled_job.status, "cancelled");
        assert!(cancelled_job.freed_comfyui);
        {
            let log = comfy_hang_log.lock().unwrap();
            assert_eq!(log.interrupt_hits, 1);
            assert_eq!(log.queue_delete_bodies.len(), 1);
            assert_eq!(log.queue_delete_bodies[0], json!({"delete": ["pid-test-1"]}));
        }
    }

    #[tokio::test]
    async fn custom_workflow_patching_and_job_tracker_never_in_catalog() {
        let _lock = MEDIA_OLLAMA_TEST_MUTEX.lock().await;

        // 1. Auto-detect positive CLIPTextEncode (excluding negative) + RandomNoise seed.
        let raw_custom = json!({
            "1": { "class_type": "UNETLoader", "inputs": { "unet_name": "my_custom_model.safetensors" } },
            "6": { "class_type": "CLIPTextEncode", "inputs": { "text": "old positive", "clip": ["2", 0] } },
            "7": { "class_type": "CLIPTextEncode", "inputs": { "text": "old negative", "clip": ["2", 0] } },
            "25": { "class_type": "RandomNoise", "inputs": { "noise_seed": 123 } },
            "30": {
                "class_type": "KSampler",
                "inputs": {
                    "positive": ["6", 0],
                    "negative": ["7", 0],
                    "seed": 456
                }
            }
        });
        let patched = patch_custom_workflow(
            &raw_custom,
            "new sunrise prompt",
            Some("ugly, blurry"),
            777_888,
            &CustomWorkflowMapping::default(),
        )
        .unwrap();
        assert_eq!(patched["6"]["inputs"]["text"], "new sunrise prompt");
        assert_eq!(patched["7"]["inputs"]["text"], "ugly, blurry");
        assert_eq!(patched["25"]["inputs"]["noise_seed"], 777_888);

        // 2. Explicit node/key mapping overrides auto-detection.
        let patched_explicit = patch_custom_workflow(
            &raw_custom,
            "explicit positive",
            None,
            999_111,
            &CustomWorkflowMapping {
                prompt_node_id: Some("6".to_string()),
                prompt_input_key: Some("text".to_string()),
                negative_node_id: None,
                negative_input_key: None,
                seed_node_id: Some("30".to_string()),
                seed_input_key: Some("seed".to_string()),
            },
        )
        .unwrap();
        assert_eq!(patched_explicit["6"]["inputs"]["text"], "explicit positive");
        assert_eq!(patched_explicit["30"]["inputs"]["seed"], 999_111);

        // 3. Save custom workflow in LocalModelsPrefs and run through full media job tracker
        //    WITHOUT installing any catalog model files, and verify it NEVER appears in catalog().
        let tmp = tempfile::tempdir().unwrap();
        let state = crate::companion::team::tests::state(tmp.path()).await;
        let wf_path = tmp.path().join("my_custom_t2i.json");
        fs::write(&wf_path, serde_json::to_string_pretty(&raw_custom).unwrap()).unwrap();

        let mut prefs = load_prefs(&state.kernel.config().home);
        prefs.custom_workflows.push(CustomComfyWorkflow {
            name: "my-qwen-custom".to_string(),
            category: ModelCategory::Image,
            workflow_path: wf_path.to_string_lossy().to_string(),
            prompt_node_id: None,
            prompt_input_key: None,
            negative_node_id: None,
            negative_input_key: None,
            seed_node_id: None,
            seed_input_key: None,
        });
        save_prefs(&state.kernel.config().home, &prefs).unwrap();

        assert!(
            catalog()
                .iter()
                .all(|m| !m.id.contains("my-qwen-custom") && !m.name.contains("my-qwen-custom")),
            "custom workflows must NEVER appear in catalog()"
        );

        let (ollama_url, _, _) = spawn_counting_mock_ollama().await;
        let (comfy_url, comfy_log) =
            spawn_mock_comfyui(MockComfyMode::Success, b"custom-png-data".to_vec()).await;
        let workspace = tmp.path().join("custom-ws");
        fs::create_dir_all(&workspace).unwrap();

        let mut req = base_media_req(ModelCategory::Image, "neon cyberpunk alley");
        req.custom_workflow = Some("my-qwen-custom".to_string());
        req.seed = Some(54321);
        let reg = MediaJobRegistry::new();
        let (st, body) = execute_media_generate_with(
            &state,
            req,
            &ollama_url,
            &comfy_url,
            workspace.clone(),
            None,
            Arc::clone(&reg),
            Duration::from_millis(15),
            true,
        )
        .await;
        assert_eq!(st, StatusCode::OK, "body={body}");
        assert_eq!(body["ok"], true);
        assert_eq!(body["status"], "completed");
        assert_eq!(body["model_id"], "custom:my-qwen-custom");
        assert_eq!(body["workspace_path"], "media/osminiai_out_00001_.png");
        assert_eq!(body["freed_comfyui"], true);
        assert_eq!(
            fs::read(workspace.join("media/osminiai_out_00001_.png")).unwrap(),
            b"custom-png-data"
        );
        let sent_wf = &comfy_log.lock().unwrap().prompt_bodies[0]["prompt"];
        assert_eq!(sent_wf["6"]["inputs"]["text"], "neon cyberpunk alley");
        assert_eq!(sent_wf["25"]["inputs"]["noise_seed"], 54321);
    }

    #[test]
    fn tolerant_thresholds_extra_model_paths_and_hidden_08b_model() {
        // 1. Tolerant RAM (15.6 GB -> 16 GB, 31.2 GB -> 32 GB) and VRAM (7800 MB -> 8 GB tier).
        assert_eq!(VramTier::from_vram_mb(7399), VramTier::Mid6Gb);
        assert_eq!(VramTier::from_vram_mb(7400), VramTier::Mainstream8Gb);
        assert_eq!(VramTier::from_vram_mb(7800), VramTier::Mainstream8Gb);

        let hw_156_7800 = hw_for_vram_ram(7800, 15_974, 100 * 1024); // 7.8 GB VRAM, 15.6 GB RAM
        assert_eq!(hw_156_7800.tier, VramTier::Mainstream8Gb);
        assert!(has_ram_gb(&hw_156_7800, 16.0));
        let r_156 = recommend_for_hardware(&hw_156_7800, &[]);
        assert_eq!(
            r_156.coding.recommended.as_ref().unwrap().id,
            "coding-ornith-9b"
        );
        assert_eq!(
            r_156.image.recommended.as_ref().unwrap().id,
            "image-z-image-turbo-int8"
        );
        assert_eq!(
            r_156.video.recommended.as_ref().unwrap().id,
            "video-wan21-1.3b-fp16"
        );

        let hw_312_24g = hw_for_vram_ram(24_576, 31_948, 100 * 1024); // 31.2 GB RAM
        assert!(has_ram_gb(&hw_312_24g, 32.0));
        let r_312 = recommend_for_hardware(&hw_312_24g, &[]);
        assert_eq!(
            r_312.image.recommended.as_ref().unwrap().id,
            "image-flux1-schnell-full"
        );
        assert_eq!(
            r_312.video.recommended.as_ref().unwrap().id,
            "video-wan21-14b-fp8"
        );

        // 2. extra_model_paths.yaml parsing + comfyui_model_installed check.
        let comfy_dir = tempfile::tempdir().unwrap();
        let shared_root = tempfile::tempdir().unwrap();
        let diff_dir = shared_root.path().join("shared_unet");
        let clip_dir = shared_root.path().join("shared_clip");
        let vae_dir = shared_root.path().join("shared_vae");
        let ckpt_dir = shared_root.path().join("shared_ckpt");
        for d in [&diff_dir, &clip_dir, &vae_dir, &ckpt_dir] {
            fs::create_dir_all(d).unwrap();
        }
        let yaml = format!(
            "# Shared models\nshared:\n    base_path: \"{}\"\n    unet: shared_unet\n    clip: |\n        shared_clip\n    vae: shared_vae\n    checkpoints: shared_ckpt\n",
            shared_root.path().display()
        );
        fs::write(comfy_dir.path().join("extra_model_paths.yaml"), yaml).unwrap();

        let parsed = parse_extra_model_paths(comfy_dir.path());
        assert!(parsed.dirs_for("diffusion_models").contains(&diff_dir));
        assert!(parsed.dirs_for("text_encoders").contains(&clip_dir));
        assert!(parsed.dirs_for("vae").contains(&vae_dir));
        assert!(parsed.dirs_for("checkpoints").contains(&ckpt_dir));

        let z_model = find_model("image-z-image-turbo-int8").unwrap();
        assert!(!comfyui_model_installed(comfy_dir.path(), &z_model));
        fs::write(diff_dir.join("z_image_turbo_int8_convrot.safetensors"), b"weights").unwrap();
        fs::write(clip_dir.join("qwen_3_4b_fp8_mixed.safetensors"), b"weights").unwrap();
        fs::write(vae_dir.join("ae.safetensors"), b"weights").unwrap();
        assert!(
            comfyui_model_installed(comfy_dir.path(), &z_model),
            "comfyui_model_installed must detect files listed via extra_model_paths.yaml"
        );

        // 3. coding-qwen35-0.8b is test_only and NEVER recommended to users on any hardware tier,
        //    while still directly addressable by find_model for CI tests.
        let m08 = find_model("coding-qwen35-0.8b").expect("0.8B still installable by explicit id");
        assert!(m08.test_only);
        for vram_mb in [0u64, 4096, 6144, 7800, 8192, 16384, 24576, 32768] {
            let hw = hw_for_vram_ram(vram_mb, 16 * 1024, 100 * 1024);
            let recs = recommend_for_hardware(&hw, &[]);
            for cat in [&recs.coding, &recs.image, &recs.video] {
                if let Some(ref rec) = cat.recommended {
                    assert_ne!(rec.id, "coding-qwen35-0.8b");
                    assert!(!rec.test_only);
                }
                if let Some(ref ru) = cat.runner_up {
                    assert_ne!(ru.id, "coding-qwen35-0.8b");
                    assert!(!ru.test_only);
                }
            }
        }
    }

    #[tokio::test]
    async fn missing_comfyui_falls_back_to_free_cloud_and_blocks_private_jobs() {
        let _lock = MEDIA_OLLAMA_TEST_MUTEX.lock().await;
        use axum::{routing::post as ax_post, Json as AxJson, Router as AxRouter};
        use base64::Engine as _;

        let valid_png = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDRcloud-fallback-png";
        let b64 = base64::engine::general_purpose::STANDARD.encode(valid_png);
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_c = Arc::clone(&hits);
        let b64_c = b64.clone();

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = AxRouter::new().route(
            "/client/v4/accounts/{acct}/ai/run/@cf/black-forest-labs/flux-1-schnell",
            ax_post(move || {
                let h = Arc::clone(&hits_c);
                let data = b64_c.clone();
                async move {
                    h.fetch_add(1, Ordering::SeqCst);
                    AxJson(json!({ "success": true, "result": { "image": data } }))
                }
            }),
        );
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let tmp = tempfile::tempdir().unwrap();
        let state = crate::companion::team::tests::state(tmp.path()).await;
        let workspace = tmp.path().join("ws");
        fs::create_dir_all(&workspace).unwrap();

        crate::cloud_media::update_cloud_media_config(
            &state.kernel.config().home,
            crate::cloud_media::CloudMediaConfigUpdate {
                cloudflare_account_id: Some("acct-fallback".to_string()),
                cloudflare_api_token: Some("tok-fallback-secret".to_string()),
                cloudflare_free_plan_confirmed: Some(true),
                ..Default::default()
            },
        )
        .unwrap();

        let cloud_opts = crate::cloud_media::CloudMediaTestOptions {
            cloudflare_base: Some(format!("http://{addr}")),
            allow_loopback_for_test: true,
            allow_ambient_sources: false,
            ..Default::default()
        };

        let hw_8gb = HardwareOverrideInput {
            gpu_name: Some("RTX 3050".to_string()),
            gpu_vendor: "nvidia".to_string(),
            vram_mb: 8192,
            ram_mb: 16384,
            free_disk_mb: 51200,
        };

        // 1. Private job MUST be hard-blocked from cloud even if ComfyUI is missing & cloud keys are configured.
        let mut priv_req = base_media_req(ModelCategory::Image, "confidential prototype");
        priv_req.private = true;
        priv_req.privacy = Some(PrivacyLevel::Private);
        priv_req.hardware = Some(hw_8gb.clone());
        let (p_st, p_body) = execute_media_generate_with_cloud_opts(
            &state,
            priv_req,
            "http://127.0.0.1:9",
            "http://127.0.0.1:9",
            workspace.clone(),
            None,
            MediaJobRegistry::new(),
            Duration::from_millis(15),
            true,
            Some(cloud_opts.clone()),
        )
        .await;
        assert_eq!(p_st, StatusCode::CONFLICT, "body={p_body}");
        assert_eq!(p_body["status"], "blocked_privacy");
        assert_eq!(hits.load(Ordering::SeqCst), 0, "private job must NEVER call cloud");

        // 2. Non-private job with ForceLocal MUST NEVER fall through to cloud!
        let mut local_only_req = base_media_req(ModelCategory::Image, "a local mug");
        local_only_req.override_mode = Some(RouteOverride::ForceLocal);
        local_only_req.hardware = Some(hw_8gb.clone());
        let (lo_st, lo_body) = execute_media_generate_with_cloud_opts(
            &state,
            local_only_req,
            "http://127.0.0.1:9",
            "http://127.0.0.1:9",
            workspace.clone(),
            None,
            MediaJobRegistry::new(),
            Duration::from_millis(15),
            true,
            Some(cloud_opts.clone()),
        )
        .await;
        assert_eq!(lo_st, StatusCode::SERVICE_UNAVAILABLE, "body={lo_body}");
        assert_eq!(lo_body["status"], "comfyui_not_running");
        assert_eq!(hits.load(Ordering::SeqCst), 0, "ForceLocal must NEVER call cloud");

        // 3. Explicit custom_workflow failing locally MUST NEVER silently fall through to cloud!
        let wf_path = tmp.path().join("explicit_local_only.json");
        fs::write(
            &wf_path,
            r#"{"6":{"class_type":"CLIPTextEncode","inputs":{"text":"old"}}}"#,
        )
        .unwrap();
        let mut explicit_wf_req = base_media_req(ModelCategory::Image, "custom local art");
        explicit_wf_req.custom_workflow_path = Some(wf_path.to_string_lossy().to_string());
        explicit_wf_req.hardware = Some(hw_8gb.clone());
        let (wf_st, wf_body) = execute_media_generate_with_cloud_opts(
            &state,
            explicit_wf_req,
            "http://127.0.0.1:9",
            "http://127.0.0.1:9",
            workspace.clone(),
            None,
            MediaJobRegistry::new(),
            Duration::from_millis(15),
            true,
            Some(cloud_opts.clone()),
        )
        .await;
        assert_eq!(wf_st, StatusCode::SERVICE_UNAVAILABLE, "body={wf_body}");
        assert_eq!(wf_body["status"], "comfyui_not_running");
        assert_eq!(
            hits.load(Ordering::SeqCst),
            0,
            "explicit custom_workflow must NEVER fall through to cloud"
        );

        // 4. Sensitive prompt from a non-private request is blocked from cloud!
        let mut sens_req = base_media_req(
            ModelCategory::Image,
            "banner with token ghp_1234567890abcdef1234567890abcdef1234",
        );
        sens_req.private = false;
        sens_req.privacy = Some(PrivacyLevel::Public);
        sens_req.hardware = Some(hw_8gb.clone());
        let (sens_st, sens_body) = execute_media_generate_with_cloud_opts(
            &state,
            sens_req,
            "http://127.0.0.1:9",
            "http://127.0.0.1:9",
            workspace.clone(),
            None,
            MediaJobRegistry::new(),
            Duration::from_millis(15),
            true,
            Some(cloud_opts.clone()),
        )
        .await;
        assert_eq!(sens_st, StatusCode::CONFLICT, "body={sens_body}");
        assert_eq!(sens_body["status"], "blocked_privacy");
        assert_eq!(
            hits.load(Ordering::SeqCst),
            0,
            "sensitive prompt must NEVER call cloud"
        );

        // 5. Does NOT auto-launch ComfyUI when ComfyUI exists on disk but has NO installed models!
        let fake_comfy = tempfile::tempdir().unwrap();
        fs::create_dir_all(fake_comfy.path().join("venv/bin")).unwrap();
        // Put a script that would create a marker file if executed — proves ensure_comfyui_running is NEVER called.
        let marker = tmp.path().join("comfy_launched_marker");
        let py_stub = fake_comfy.path().join("venv/bin/python3");
        fs::write(
            &py_stub,
            format!("#!/bin/sh\ntouch {}\nexit 1\n", marker.display()),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&py_stub, fs::Permissions::from_mode(0o755)).unwrap();
        }
        fs::write(fake_comfy.path().join("main.py"), b"# comfy").unwrap();

        let mut no_model_req = base_media_req(ModelCategory::Image, "a local-only chair");
        no_model_req.override_mode = Some(RouteOverride::ForceLocal);
        no_model_req.hardware = Some(hw_8gb.clone());
        let (nm_st, nm_body) = execute_media_generate_with_cloud_opts(
            &state,
            no_model_req,
            "http://127.0.0.1:9",
            "http://127.0.0.1:9",
            workspace.clone(),
            Some(fake_comfy.path().to_path_buf()),
            MediaJobRegistry::new(),
            Duration::from_millis(15),
            true,
            Some(cloud_opts.clone()),
        )
        .await;
        assert_eq!(nm_st, StatusCode::BAD_REQUEST, "body={nm_body}");
        assert_eq!(nm_body["status"], "model_not_installed");
        assert!(
            !marker.exists(),
            "ComfyUI must NOT be auto-launched when no catalog model or custom workflow exists"
        );

        // 6. Non-private job automatically falls back from missing ComfyUI -> confirmed-free Cloudflare image.
        let mut pub_req = base_media_req(ModelCategory::Image, "a blue ceramic mug");
        pub_req.private = false;
        pub_req.privacy = Some(PrivacyLevel::Public);
        pub_req.hardware = Some(hw_8gb);
        let (f_st, f_body) = execute_media_generate_with_cloud_opts(
            &state,
            pub_req,
            "http://127.0.0.1:9",
            "http://127.0.0.1:9",
            workspace.clone(),
            None,
            MediaJobRegistry::new(),
            Duration::from_millis(15),
            true,
            Some(cloud_opts),
        )
        .await;
        assert_eq!(f_st, StatusCode::OK, "body={f_body}");
        assert_eq!(f_body["ok"], true);
        assert_eq!(f_body["provider"], "cloudflare_workers_ai");
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        let rel = f_body["workspace_path"].as_str().unwrap();
        assert_eq!(fs::read(workspace.join(rel)).unwrap(), valid_png);

        server.abort();
    }

    #[tokio::test]
    async fn auto_picks_saved_custom_workflow_when_no_catalog_model_installed() {
        let _lock = MEDIA_OLLAMA_TEST_MUTEX.lock().await;
        let tmp = tempfile::tempdir().unwrap();
        let state = crate::companion::team::tests::state(tmp.path()).await;
        let empty_comfy_dir = tempfile::tempdir().unwrap();
        let workspace = tmp.path().join("ws");
        fs::create_dir_all(&workspace).unwrap();

        let raw_custom = json!({
            "6": { "class_type": "CLIPTextEncode", "inputs": { "text": "old positive", "clip": ["2", 0] } },
            "25": { "class_type": "RandomNoise", "inputs": { "noise_seed": 123 } },
            "30": { "class_type": "KSampler", "inputs": { "positive": ["6", 0], "seed": 456 } }
        });
        let wf_path = tmp.path().join("auto_picked_t2i.json");
        fs::write(&wf_path, serde_json::to_string_pretty(&raw_custom).unwrap()).unwrap();

        let mut prefs = load_prefs(&state.kernel.config().home);
        prefs.custom_workflows.push(CustomComfyWorkflow {
            name: "my-auto-t2i".to_string(),
            category: ModelCategory::Image,
            workflow_path: wf_path.to_string_lossy().to_string(),
            prompt_node_id: None,
            prompt_input_key: None,
            negative_node_id: None,
            negative_input_key: None,
            seed_node_id: None,
            seed_input_key: None,
        });
        save_prefs(&state.kernel.config().home, &prefs).unwrap();

        let (ollama_url, _, _) = spawn_counting_mock_ollama().await;
        let (comfy_url, comfy_log) =
            spawn_mock_comfyui(MockComfyMode::Success, b"\x89PNG\r\n\x1a\nauto-wf-img".to_vec())
                .await;

        // Pass NO `custom_workflow` and NO `model_id` — must auto-pick `my-auto-t2i`!
        let mut req = base_media_req(ModelCategory::Image, "a cozy cabin in the snow");
        req.seed = Some(13579);
        let (st, body) = execute_media_generate_with(
            &state,
            req,
            &ollama_url,
            &comfy_url,
            workspace.clone(),
            Some(empty_comfy_dir.path().to_path_buf()),
            MediaJobRegistry::new(),
            Duration::from_millis(15),
            true,
        )
        .await;
        assert_eq!(st, StatusCode::OK, "body={body}");
        assert_eq!(body["ok"], true);
        assert_eq!(body["model_id"], "custom:my-auto-t2i");
        let sent_wf = &comfy_log.lock().unwrap().prompt_bodies[0]["prompt"];
        assert_eq!(sent_wf["6"]["inputs"]["text"], "a cozy cabin in the snow");
        assert_eq!(sent_wf["25"]["inputs"]["noise_seed"], 13579);
    }

    #[tokio::test]
    async fn poll_comfyui_history_fails_fast_on_three_consecutive_errors_and_managed_exit() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("ws");
        fs::create_dir_all(&ws).unwrap();

        // 1. Bind a closed loopback port (simulating ComfyUI crashed mid-job).
        let closed = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let closed_addr = closed.local_addr().unwrap();
        drop(closed);
        let dead_comfy = format!("http://{closed_addr}");

        let reg = MediaJobRegistry::new();
        let (job_id, mut cancel_rx) = reg
            .try_begin(ModelCategory::Image, "test-model".to_string(), dead_comfy.clone())
            .unwrap();
        let started = std::time::Instant::now();
        let outcome = run_media_poll_and_fetch(
            &reg,
            &job_id,
            ModelCategory::Image,
            &dead_comfy,
            "prompt-crashed-1",
            &ws,
            Duration::from_millis(10),
            &mut cancel_rx,
        )
        .await;
        // Windows loopback TCP SYN retries take ~2s per refused connection (~6s for 3 attempts),
        // still far below the 300s/600s media generation timeout.
        let fail_fast_limit = if cfg!(windows) {
            Duration::from_secs(15)
        } else {
            Duration::from_secs(5)
        };
        assert!(
            started.elapsed() < fail_fast_limit,
            "should fail fast after 3 consecutive errors, not wait for timeout (elapsed={:?})",
            started.elapsed()
        );
        match outcome {
            MediaMonitorOutcome::Failed(msg) => {
                assert!(
                    msg.contains("ComfyUI stopped unexpectedly") && msg.contains("graphics memory"),
                    "unexpected error message: {msg}"
                );
            }
            _ => panic!("expected Failed outcome when ComfyUI stops responding"),
        }

        // 2. Managed child exiting immediately triggers immediate fail-fast on first poll.
        #[cfg(not(windows))]
        {
            let mut exited_child = Command::new("sh").args(["-c", "exit 1"]).spawn().unwrap();
            let _ = exited_child.wait();
            // Spawn a fresh process that exits right away so try_wait returns Ok(Some(_)).
            let quick_child = Command::new("sh").args(["-c", "exit 1"]).spawn().unwrap();
            tokio::time::sleep(Duration::from_millis(50)).await;
            crate::comfy_launcher::set_managed_child_for_test(quick_child, dead_comfy.clone());
            assert!(crate::comfy_launcher::managed_comfyui_exited());

            let reg2 = MediaJobRegistry::new();
            let (job_id2, mut cancel_rx2) = reg2
                .try_begin(ModelCategory::Image, "test-model".to_string(), dead_comfy.clone())
                .unwrap();
            let outcome2 = run_media_poll_and_fetch(
                &reg2,
                &job_id2,
                ModelCategory::Image,
                &dead_comfy,
                "prompt-crashed-2",
                &ws,
                Duration::from_secs(30),
                &mut cancel_rx2,
            )
            .await;
            crate::comfy_launcher::stop_managed_comfyui();
            match outcome2 {
                MediaMonitorOutcome::Failed(msg) => {
                    assert!(msg.contains("ComfyUI stopped unexpectedly"));
                }
                _ => panic!("expected immediate Failed outcome when managed ComfyUI exited"),
            }
        }
    }

    #[tokio::test]
    async fn custom_workflows_list_delete_comfyui_status_and_persisted_media_jobs_work() {
        let tmp = tempfile::tempdir().unwrap();
        let state = crate::companion::team::tests::state(tmp.path()).await;
        let home = state.kernel.config().home.clone();

        // 1. Custom workflow list & delete endpoints
        let wf_path = tmp.path().join("wf.json");
        fs::write(
            &wf_path,
            r#"{"1":{"class_type":"CLIPTextEncode","inputs":{"text":"hi"}}}"#,
        )
        .unwrap();
        let save_res = api_save_custom_workflow(
            State(state.clone()),
            Json(CustomComfyWorkflow {
                name: "portrait-wf".to_string(),
                category: ModelCategory::Image,
                workflow_path: wf_path.to_string_lossy().to_string(),
                prompt_node_id: None,
                prompt_input_key: None,
                negative_node_id: None,
                negative_input_key: None,
                seed_node_id: None,
                seed_input_key: None,
            }),
        )
        .await;
        assert_eq!(save_res.status(), StatusCode::OK);

        let listed = api_list_custom_workflows(State(state.clone())).await.0;
        assert_eq!(listed["workflows"].as_array().unwrap().len(), 1);
        assert_eq!(listed["workflows"][0]["name"], "portrait-wf");

        let del_res = api_delete_custom_workflow(
            State(state.clone()),
            AxumPath("portrait-wf".to_string()),
        )
        .await;
        assert_eq!(del_res.status(), StatusCode::OK);
        let listed_after = api_list_custom_workflows(State(state.clone())).await.0;
        assert!(listed_after["workflows"].as_array().unwrap().is_empty());

        let del_missing = api_delete_custom_workflow(
            State(state.clone()),
            AxumPath("does-not-exist".to_string()),
        )
        .await;
        assert_eq!(del_missing.status(), StatusCode::NOT_FOUND);

        // 2. ComfyUI status endpoint returns expected JSON schema
        let status_json = api_comfyui_status(State(state.clone())).await.0;
        assert!(status_json.get("saved_dir").is_some());
        assert!(status_json.get("detected_dir").is_some());
        assert!(status_json.get("layout").is_some());
        assert!(status_json["running"].is_boolean());
        assert!(status_json.get("running_url").is_some());
        assert!(status_json["started_by_us"].is_boolean());

        // 3. Persist media jobs across restarts, capped at 100, filterable by agent_id
        for i in 0..105 {
            let aid = if i % 2 == 0 {
                Some("agent-alpha".to_string())
            } else {
                Some("agent-beta".to_string())
            };
            upsert_persisted_media_job(
                &home,
                &MediaJobStatus {
                    job_id: format!("media-{i:04}"),
                    category: "image".to_string(),
                    model_id: "test-model".to_string(),
                    status: "completed".to_string(),
                    phase: "Completed".to_string(),
                    prompt_id: None,
                    workspace_path: Some(format!("media/out_{i}.png")),
                    output_filename: Some(format!("out_{i}.png")),
                    output_bytes: Some(128),
                    error: None,
                    unloaded_ollama: Vec::new(),
                    freed_comfyui: false,
                    agent_id: aid,
                    session: Some("default".to_string()),
                    updated_ms: 1000 + i as u64,
                },
            );
        }
        let all_disk = load_persisted_media_jobs(&home);
        assert_eq!(all_disk.len(), 100, "persisted media jobs must be capped at 100");
        assert_eq!(all_disk.first().unwrap().job_id, "media-0005");
        assert_eq!(all_disk.last().unwrap().job_id, "media-0104");

        let alpha_resp = api_media_jobs(
            State(state.clone()),
            Query(MediaJobsQuery {
                agent_id: Some("agent-alpha".to_string()),
            }),
        )
        .await
        .0;
        let alpha_jobs = alpha_resp["jobs"].as_array().unwrap();
        assert!(!alpha_jobs.is_empty());
        assert!(alpha_jobs
            .iter()
            .all(|j| j["agent_id"].as_str() == Some("agent-alpha")));
        assert_eq!(alpha_jobs[0]["job_id"], "media-0104");
    }
}
