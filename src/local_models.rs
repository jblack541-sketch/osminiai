//! Hardware-aware local model recommendations, local-vs-cloud job routing,
//! approval-gated background installation for Ollama and ComfyUI models, and
//! stock ComfyUI workflow generation with Ollama VRAM unloading.
//!
//! Every model in the verified catalog is permissively licensed (Apache-2.0 or
//! MIT) and safe for commercial use. Private jobs never leave this PC, and paid
//! cloud services always require explicit approval.

use crate::approvals::BoundApprovalCheck;
use crate::dashboard::{localhost_request, DashboardState};
use crate::local_ai::LocalAiConfig;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

const DEFAULT_OLLAMA_URL: &str = "http://127.0.0.1:11434";
const DEFAULT_COMFYUI_URL: &str = "http://127.0.0.1:8188";
const PREFS_FILE_NAME: &str = "local-models.json";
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
            5500..=7499 => Self::Mid6Gb,
            7500..=11499 => Self::Mainstream8Gb,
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
            note: Some("Native stock ComfyUI Z-Image-Turbo INT8 (diffusion + Qwen3-4B FP8 text encoder + VAE; 100% Apache-2.0).".to_string()),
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
    // Allow ~7% OS/BIOS reserved margin on real PCs (e.g., 16 GB RAM reporting ~15.4 GB).
    let min_mb = (target_gb * 0.93 * 1024.0).floor() as u64;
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
    let recommended = rec_id.and_then(find_model);
    let runner_up = runner_up_id.and_then(find_model);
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
            Some("coding-qwen35-0.8b"),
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

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LocalModelsPrefs {
    #[serde(default)]
    pub override_mode: RouteOverride,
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
/// Checks `OSMINIAI_COMFYUI_DIR` first, then `<home>/tools/comfyui`,
/// `<home>/comfyui`, `~/ComfyUI`, and `C:\AI\ComfyUI` on Windows.
pub fn discover_comfyui_dir(home: &Path) -> Option<PathBuf> {
    if let Some(env_dir) = std::env::var_os("OSMINIAI_COMFYUI_DIR") {
        if !env_dir.is_empty() {
            let candidate = PathBuf::from(env_dir);
            if candidate.is_dir() {
                return Some(candidate);
            }
        }
    }
    let mut candidates = vec![home.join("tools").join("comfyui"), home.join("comfyui")];
    #[cfg(unix)]
    {
        if let Some(user_home) = std::env::var_os("HOME").filter(|h| !h.is_empty()) {
            candidates.push(PathBuf::from(user_home).join("ComfyUI"));
        }
    }
    #[cfg(windows)]
    {
        if let Some(user_home) = std::env::var_os("USERPROFILE").filter(|h| !h.is_empty()) {
            candidates.push(PathBuf::from(user_home).join("ComfyUI"));
        }
        candidates.push(PathBuf::from(r"C:\AI\ComfyUI"));
    }
    candidates.into_iter().find(|p| p.is_dir())
}

/// Map a verified catalog `ModelFile` to its exact stock ComfyUI `models/` subfolder.
pub fn comfyui_file_target(comfyui_dir: &Path, file: &ModelFile) -> PathBuf {
    let file_name = Path::new(&file.name)
        .file_name()
        .or_else(|| Path::new(&file.path).file_name())
        .and_then(|s| s.to_str())
        .unwrap_or("model.safetensors");
    let subfolder = if file.path.contains("diffusion_models/") {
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
    };
    comfyui_dir.join("models").join(subfolder).join(file_name)
}

fn comfyui_model_installed(comfyui_dir: &Path, model: &CatalogModel) -> bool {
    if model.runtime != ModelRuntime::Comfyui || model.files.is_empty() {
        return false;
    }
    model.files.iter().all(|file| {
        let target = comfyui_file_target(comfyui_dir, file);
        fs::metadata(target)
            .map(|m| m.is_file() && m.len() == file.size_bytes)
            .unwrap_or(false)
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
            json!({
                "1": {
                    "class_type": "UNETLoader",
                    "inputs": {
                        "unet_name": "z_image_turbo_int8_convrot.safetensors",
                        "weight_dtype": "default"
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
                "5": {
                    "class_type": "CLIPTextEncode",
                    "inputs": {
                        "text": negative_prompt,
                        "clip": ["2", 0]
                    }
                },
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
                        "model": ["1", 0],
                        "seed": seed,
                        "steps": s,
                        "cfg": 1.0,
                        "sampler_name": "euler",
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
    unloaded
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
}

fn media_paid_cloud_binding_key(
    category: ModelCategory,
    model_id: Option<&str>,
    prompt: &str,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(category.as_str().as_bytes());
    hasher.update(b":");
    hasher.update(model_id.unwrap_or("").trim().as_bytes());
    hasher.update(b":");
    hasher.update(prompt.trim().as_bytes());
    format!(
        "media:{}:{}",
        category.as_str(),
        hex::encode(hasher.finalize())
    )
}

pub(crate) async fn submit_media_generate_with(
    state: &DashboardState,
    req: MediaGenerateRequest,
    ollama_base: &str,
    comfyui_base: &str,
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
    let hw = match req.hardware {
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

    let privacy = if req.private || req.privacy == Some(PrivacyLevel::Private) {
        PrivacyLevel::Private
    } else {
        req.privacy.unwrap_or(PrivacyLevel::Public)
    };
    let override_mode = req
        .override_mode
        .unwrap_or_else(|| load_prefs(&home).override_mode);

    // NEVER trust any caller-supplied paid_cloud_approved boolean.
    let decision = route_job(
        &hw,
        &RouteRequest {
            category: req.category,
            privacy,
            override_mode,
            complexity: JobComplexity::Standard,
            paid_cloud_approved: false,
            free_cloud_available: req.free_cloud_available,
            paid_cloud_available: req.paid_cloud_available,
            installed_ollama: Vec::new(),
        },
    );

    match decision.target {
        RouteTarget::BlockedPrivacy => (
            StatusCode::CONFLICT,
            json!({
                "ok": false,
                "status": "blocked_privacy",
                "route": decision,
                "error": decision.reason,
            }),
        ),
        RouteTarget::NeedsPaidApproval | RouteTarget::PaidCloud => {
            if privacy == PrivacyLevel::Private {
                return (
                    StatusCode::CONFLICT,
                    json!({
                        "ok": false,
                        "status": "blocked_privacy",
                        "route": decision,
                        "error": blocked_privacy_message(req.category),
                    }),
                );
            }
            let session_id = req
                .session
                .clone()
                .unwrap_or_else(|| state.kernel.default_session().to_string());
            let binding_key = media_paid_cloud_binding_key(
                req.category,
                req.model_id.as_deref(),
                &req.prompt,
            );
            match state
                .kernel
                .approvals()
                .check_and_consume_bound_approval("paid_cloud_media", &binding_key)
            {
                BoundApprovalCheck::Pending(existing_id) => (
                    StatusCode::OK,
                    json!({
                        "ok": false,
                        "status": "pending_paid_approval",
                        "needs_paid_approval": true,
                        "approval_id": existing_id,
                        "route": decision,
                        "message": format!(
                            "Paid cloud {} generation is still waiting for your approval. Open Approvals to allow or deny request {existing_id}.",
                            req.category.as_str()
                        ),
                    }),
                ),
                BoundApprovalCheck::DeniedConsumed(denied_id) => (
                    StatusCode::OK,
                    json!({
                        "ok": false,
                        "status": "paid_cloud_denied",
                        "needs_paid_approval": false,
                        "approval_id": denied_id,
                        "route": decision,
                        "message": "Paid cloud media generation was denied. Nothing was sent online.",
                    }),
                ),
                BoundApprovalCheck::ApprovedConsumed(approved_id) => (
                    StatusCode::OK,
                    json!({
                        "ok": true,
                        "status": "approved_paid_cloud",
                        "approval_id": approved_id,
                        "route": decision,
                        "message": "Paid cloud media generation was approved for this single job.",
                    }),
                ),
                BoundApprovalCheck::None => match state.kernel.approvals().enqueue_pending(
                    "paid_cloud_media",
                    &format!("Allow paid cloud {} generation", req.category.as_str()),
                    Some(&session_id),
                    json!({
                        "category": req.category.as_str(),
                        "binding_key": binding_key,
                        "reason": decision.reason,
                    }),
                ) {
                    Ok(appr) => (
                        StatusCode::OK,
                        json!({
                            "ok": false,
                            "status": "pending_paid_approval",
                            "needs_paid_approval": true,
                            "approval_id": appr.id,
                            "route": decision,
                            "message": format!(
                                "Paid cloud {} generation needs your approval before anything is sent online. Open Approvals to allow or deny request {}.",
                                req.category.as_str(),
                                appr.id
                            ),
                        }),
                    ),
                    Err(e) => (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        json!({
                            "ok": false,
                            "error": format!("Could not create paid cloud approval request: {e}"),
                        }),
                    ),
                },
            }
        }
        RouteTarget::FreeCloud => (
            StatusCode::OK,
            json!({
                "ok": true,
                "status": "routed_free_cloud",
                "route": decision,
                "message": decision.reason,
            }),
        ),
        RouteTarget::Local => {
            let selected_model_id = match req.model_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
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
                    m.id
                }
                None => match decision.model.as_ref() {
                    Some(m) => m.id.clone(),
                    None => {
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
            };

            let Ok(validated_comfyui) = validate_loopback_ollama_url(comfyui_base) else {
                return (
                    StatusCode::BAD_REQUEST,
                    json!({
                        "ok": false,
                        "error": "ComfyUI address must stay on this PC (loopback only)."
                    }),
                );
            };

            let unloaded_ollama = unload_ollama_models(ollama_base).await;
            let seed = req.seed.unwrap_or(42);
            let workflow = match req.category {
                ModelCategory::Image => build_text_to_image_workflow(
                    &selected_model_id,
                    &req.prompt,
                    &req.negative_prompt,
                    req.width.unwrap_or(1024),
                    req.height.unwrap_or(1024),
                    req.steps.unwrap_or(0),
                    seed,
                ),
                ModelCategory::Video => build_text_to_video_workflow(
                    &selected_model_id,
                    &req.prompt,
                    &req.negative_prompt,
                    req.width.unwrap_or(832),
                    req.height.unwrap_or(480),
                    req.length.unwrap_or(33),
                    req.steps.unwrap_or(0),
                    seed,
                ),
                ModelCategory::Coding => unreachable!(),
            };

            let client = match reqwest::Client::builder()
                .no_proxy()
                .connect_timeout(Duration::from_secs(3))
                .timeout(Duration::from_secs(15))
                .build()
            {
                Ok(c) => c,
                Err(e) => {
                    return (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        json!({
                            "ok": false,
                            "error": format!("Could not build ComfyUI client: {e}")
                        }),
                    );
                }
            };

            let prompt_url = format!("{validated_comfyui}/prompt");
            match client
                .post(&prompt_url)
                .json(&json!({ "prompt": workflow }))
                .send()
                .await
            {
                Ok(resp) if resp.status().is_success() => {
                    let comfy_body: serde_json::Value = resp.json().await.unwrap_or_default();
                    let prompt_id = comfy_body["prompt_id"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string();
                    (
                        StatusCode::OK,
                        json!({
                            "ok": true,
                            "status": "queued",
                            "prompt_id": prompt_id,
                            "model_id": selected_model_id,
                            "unloaded_ollama_models": unloaded_ollama,
                            "workflow": workflow,
                            "route": decision,
                            "comfyui_response": comfy_body,
                        }),
                    )
                }
                Ok(resp) => {
                    let code = resp.status().as_u16();
                    let detail = resp.text().await.unwrap_or_default();
                    (
                        StatusCode::BAD_GATEWAY,
                        json!({
                            "ok": false,
                            "status": "comfyui_error",
                            "error": format!("ComfyUI rejected the workflow (HTTP {code}): {}", detail.trim()),
                            "unloaded_ollama_models": unloaded_ollama,
                            "route": decision,
                        }),
                    )
                }
                Err(_) => (
                    StatusCode::SERVICE_UNAVAILABLE,
                    json!({
                        "ok": false,
                        "status": "comfyui_not_running",
                        "error": format!(
                            "ComfyUI is not running at {validated_comfyui}. Start ComfyUI on this PC, then try again."
                        ),
                        "unloaded_ollama_models": unloaded_ollama,
                        "workflow": workflow,
                        "route": decision,
                    }),
                ),
            }
        }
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

pub async fn api_sample_workflows() -> Json<serde_json::Value> {
    Json(json!({
        "text_to_image": {
            "z_image_turbo_int8": build_text_to_image_workflow(
                "image-z-image-turbo-int8",
                "a clean studio photograph of a ceramic coffee mug on a wooden desk, natural morning light",
                "blurry, watermark, low quality",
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

pub async fn api_prefs(
    State(state): State<DashboardState>,
    Json(prefs): Json<LocalModelsPrefs>,
) -> Response {
    let home = state.kernel.config().home.clone();
    match save_prefs(&home, &prefs) {
        Ok(()) => Json(json!({
            "ok": true,
            "override_mode": prefs.override_mode,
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Mutex as StdMutex,
    };
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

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
        assert_eq!(r0.coding.runner_up.as_ref().unwrap().id, "coding-qwen35-0.8b");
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

    #[tokio::test]
    async fn workflows_skills_and_media_generate_privacy_and_approval() {
        // 1. Validate built-in workflow graphs.
        let z_wf = build_text_to_image_workflow("image-z-image-turbo-int8", "a red fox", "", 1024, 1024, 8, 7);
        assert_eq!(z_wf["1"]["class_type"], "UNETLoader");
        assert_eq!(z_wf["1"]["inputs"]["unet_name"], "z_image_turbo_int8_convrot.safetensors");
        assert_eq!(z_wf["2"]["class_type"], "CLIPLoader");
        assert_eq!(z_wf["2"]["inputs"]["type"], "lumina2");
        assert_eq!(z_wf["7"]["inputs"]["steps"], 8);

        let flux_wf = build_text_to_image_workflow("image-flux1-schnell-fp8", "a red fox", "", 1024, 1024, 4, 7);
        assert_eq!(flux_wf["1"]["class_type"], "CheckpointLoaderSimple");
        assert_eq!(flux_wf["5"]["inputs"]["steps"], 4);

        let wan_wf = build_text_to_video_workflow("video-wan21-1.3b-fp16", "ocean waves", "", 832, 480, 33, 20, 7);
        assert_eq!(wan_wf["1"]["class_type"], "UNETLoader");
        assert_eq!(wan_wf["2"]["inputs"]["type"], "wan");
        assert_eq!(wan_wf["6"]["class_type"], "EmptyHunyuanLatentVideo");
        assert_eq!(wan_wf["9"]["class_type"], "SaveAnimatedWEBP");

        // 2. Validate shipped skill JSON files parse cleanly.
        let img_skill = crate::skills::parse_skill_json(include_str!("../skills/local-image-generate.json"))
            .expect("skills/local-image-generate.json must parse");
        assert_eq!(img_skill.name, "local-image-generate");
        let vid_skill = crate::skills::parse_skill_json(include_str!("../skills/local-video-generate.json"))
            .expect("skills/local-video-generate.json must parse");
        assert_eq!(vid_skill.name, "local-video-generate");

        // 3. Privacy & paid-cloud ApprovalGate enforcement in submit_media_generate_with.
        let tmp = tempfile::tempdir().unwrap();
        let state = crate::companion::team::tests::state(tmp.path()).await;

        let (priv_status, priv_body) = submit_media_generate_with(
            &state,
            MediaGenerateRequest {
                category: ModelCategory::Video,
                prompt: "private family clip".to_string(),
                negative_prompt: String::new(),
                model_id: None,
                width: None,
                height: None,
                length: None,
                steps: None,
                seed: None,
                private: true,
                privacy: None,
                override_mode: Some(RouteOverride::ForceCloud),
                free_cloud_available: true,
                paid_cloud_available: true,
                hardware: Some(HardwareOverrideInput {
                    gpu_name: Some("4GB GPU".to_string()),
                    gpu_vendor: "nvidia".to_string(),
                    vram_mb: 4096,
                    ram_mb: 16384,
                    free_disk_mb: 51200,
                }),
                session: None,
            },
            "http://127.0.0.1:9",
            "http://127.0.0.1:9",
        )
        .await;
        assert_eq!(priv_status, StatusCode::CONFLICT);
        assert_eq!(priv_body["status"], "blocked_privacy");

        let paid_req = MediaGenerateRequest {
            category: ModelCategory::Image,
            prompt: "public landscape".to_string(),
            negative_prompt: String::new(),
            model_id: None,
            width: None,
            height: None,
            length: None,
            steps: None,
            seed: None,
            private: false,
            privacy: Some(PrivacyLevel::Public),
            override_mode: Some(RouteOverride::Auto),
            free_cloud_available: false,
            paid_cloud_available: true,
            hardware: Some(HardwareOverrideInput {
                gpu_name: None,
                gpu_vendor: "none".to_string(),
                vram_mb: 0,
                ram_mb: 16384,
                free_disk_mb: 51200,
            }),
            session: None,
        };
        let (p1_status, p1_body) = submit_media_generate_with(
            &state,
            paid_req.clone(),
            "http://127.0.0.1:9",
            "http://127.0.0.1:9",
        )
        .await;
        assert_eq!(p1_status, StatusCode::OK);
        assert_eq!(p1_body["status"], "pending_paid_approval");
        let appr_id = p1_body["approval_id"].as_str().unwrap().to_string();
        state
            .kernel
            .approvals()
            .decide(&appr_id, crate::approvals::ApprovalDecision::Allow)
            .unwrap();
        let (p2_status, p2_body) = submit_media_generate_with(
            &state,
            paid_req,
            "http://127.0.0.1:9",
            "http://127.0.0.1:9",
        )
        .await;
        assert_eq!(p2_status, StatusCode::OK);
        assert_eq!(p2_body["status"], "approved_paid_cloud");

        // 4. Local run returns clear comfyui_not_running when ComfyUI isn't listening.
        let (down_status, down_body) = submit_media_generate_with(
            &state,
            MediaGenerateRequest {
                category: ModelCategory::Image,
                prompt: "studio mug".to_string(),
                negative_prompt: String::new(),
                model_id: None,
                width: None,
                height: None,
                length: None,
                steps: None,
                seed: None,
                private: true,
                privacy: None,
                override_mode: Some(RouteOverride::Auto),
                free_cloud_available: false,
                paid_cloud_available: false,
                hardware: Some(HardwareOverrideInput {
                    gpu_name: Some("RTX 3050".to_string()),
                    gpu_vendor: "nvidia".to_string(),
                    vram_mb: 8192,
                    ram_mb: 16384,
                    free_disk_mb: 51200,
                }),
                session: None,
            },
            "http://127.0.0.1:9",
            "http://127.0.0.1:9",
        )
        .await;
        assert_eq!(down_status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(down_body["status"], "comfyui_not_running");
    }
}
