//! Hardware-aware local model recommendations, local-vs-cloud job routing,
//! and approval-gated background installation for Ollama coding models.
//!
//! Every model in the verified catalog is permissively licensed (Apache-2.0 or
//! MIT) and safe for commercial use. Private jobs never leave this PC, and paid
//! cloud services always require explicit approval.

use crate::dashboard::{localhost_request, DashboardState};
use crate::local_ai::LocalAiConfig;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

const DEFAULT_OLLAMA_URL: &str = "http://127.0.0.1:11434";
const PREFS_FILE_NAME: &str = "local-models.json";
const COMFYUI_MANUAL_NOTE: &str =
    "ComfyUI one-click download is coming next; you can place these files in ComfyUI today.";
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
        } else if tier < VramTier::Mainstream8Gb {
            honesty_notes.push(
                "Local images and video need at least 8 GB of graphics memory. Local coding still runs on this PC.".to_string(),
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
                let can_one_click = model.runtime == ModelRuntime::Ollama;
                let note = if can_one_click {
                    None
                } else {
                    Some(COMFYUI_MANUAL_NOTE.to_string())
                };
                (installed, matched, enough_disk, can_one_click, note)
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

    // Stock ComfyUI FLUX.1-schnell FP8 needs 12 GB+ VRAM + 16 GB+ RAM, OR 8 GB VRAM + 24 GB+ RAM.
    // FLUX.1-schnell BF16 + encoders needs 24 GB+ VRAM + 32 GB+ RAM.
    let (image_rec, image_ru, image_reason, image_warn) = match hw.tier {
        VramTier::CpuOnly | VramTier::Low4Gb | VramTier::Mid6Gb => (
            None,
            None,
            "Needs 12 GB VRAM (or 8 GB VRAM with 24 GB RAM) for stock ComfyUI.".to_string(),
            None,
        ),
        VramTier::Mainstream8Gb => {
            if has_ram_gb(hw, 24.0) {
                (
                    Some("image-flux1-schnell-fp8"),
                    None,
                    format!("Native ComfyUI FLUX.1-schnell FP8 runs with CPU offload on 8 GB VRAM + 24 GB+ RAM. {COMFYUI_MANUAL_NOTE}"),
                    None,
                )
            } else {
                (
                    None,
                    None,
                    "Needs 12 GB VRAM (or 8 GB VRAM with 24 GB RAM) for stock ComfyUI.".to_string(),
                    None,
                )
            }
        }
        VramTier::High12To16Gb => {
            if has_ram_gb(hw, 16.0) {
                (
                    Some("image-flux1-schnell-fp8"),
                    None,
                    format!("Native ComfyUI FLUX.1-schnell FP8 all-in-one checkpoint fits 12-16 GB VRAM. {COMFYUI_MANUAL_NOTE}"),
                    None,
                )
            } else {
                (
                    None,
                    None,
                    "Needs at least 16 GB system RAM alongside 12 GB+ VRAM for stock ComfyUI."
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
                    format!("Native ComfyUI FLUX.1-schnell BF16 with full text encoders fits 24 GB+ VRAM and 32 GB+ RAM. {COMFYUI_MANUAL_NOTE}"),
                    None,
                )
            } else if has_ram_gb(hw, 16.0) {
                (
                    Some("image-flux1-schnell-fp8"),
                    None,
                    format!("Native ComfyUI FLUX.1-schnell FP8 fits 24 GB+ VRAM with 16 GB RAM (BF16 needs 32 GB RAM). {COMFYUI_MANUAL_NOTE}"),
                    None,
                )
            } else {
                (
                    None,
                    None,
                    "Needs at least 16 GB system RAM for stock ComfyUI FLUX.1-schnell.".to_string(),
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
                    format!("Short 480p Wan2.1 1.3B video generation fits 8 GB VRAM + 16 GB RAM. {COMFYUI_MANUAL_NOTE}"),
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
                    format!("BF16 480p Wan2.1 1.3B fits 12-16 GB VRAM + 16 GB RAM. {COMFYUI_MANUAL_NOTE}"),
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
                    format!("Higher-detail 480p/720p Wan2.1 14B FP8 fits 24 GB+ VRAM and 32 GB+ RAM. {COMFYUI_MANUAL_NOTE}"),
                    None,
                )
            } else if has_ram_gb(hw, 16.0) {
                (
                    Some("video-wan21-1.3b-bf16"),
                    Some("video-wan21-1.3b-fp16"),
                    format!("Wan2.1 1.3B BF16 fits 16 GB RAM (Wan2.1 14B FP8 needs 32 GB RAM). {COMFYUI_MANUAL_NOTE}"),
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
        ModelCategory::Image => "This job is private, so OSminiAI will never send it online. Your current hardware cannot run local image generation (needs 12 GB VRAM, or 8 GB VRAM with 24 GB RAM).".to_string(),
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
                        reason: "Needs 12 GB VRAM (or 8 GB VRAM with 24 GB RAM) for stock ComfyUI, and no online image service is configured.".to_string(),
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
        let ctx = model.recommended_ctx.unwrap_or(16384);
        inner.status.status = "installed".to_string();
        inner.status.phase = "installed".to_string();
        inner.status.percent = Some(100);
        inner.status.error = None;
        inner.status.message = format!(
            "Installed {} into Ollama (recommended settings: {} context, Q8 KV cache, 5m keep-alive).",
            model.name, ctx
        );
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

pub async fn install_model(
    home: &Path,
    req: InstallRequest,
) -> Result<InstallResponse, (StatusCode, String)> {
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
        assert_eq!(items.len(), 12, "expected 7 coding + 2 image + 3 video models");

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
        assert_eq!(r0.coding.recommended.as_ref().unwrap().recommended_ctx, Some(16384));
        assert!(!r0.image.supported_locally);
        assert!(!r0.video.supported_locally);
        assert!(r0.kv_cache_note.contains("OLLAMA_KV_CACHE_TYPE=q8_0"));

        // 2. Low4Gb & Mid6Gb -> Qwen3.5 4B, no Sana image, no video
        for vram in [4096, 6144] {
            let hw = hw_for_vram(vram, disk_100gb);
            let r = recommend_for_hardware(&hw, &[]);
            assert_eq!(r.coding.recommended.as_ref().unwrap().id, "coding-qwen35-4b");
            assert!(!r.image.supported_locally);
            assert!(!r.video.supported_locally);
        }

        // 3. Mainstream8Gb with 16 GB RAM -> Ornith 9B + Wan2.1 1.3B, NO FLUX.1-schnell FP8
        let hw8_16 = hw_for_vram_ram(8192, 16 * 1024, disk_100gb);
        let r8_16 = recommend_for_hardware(&hw8_16, &["local-coder:9b".to_string()]);
        assert_eq!(r8_16.coding.recommended.as_ref().unwrap().id, "coding-ornith-9b");
        assert!(r8_16.coding.installed);
        assert_eq!(r8_16.coding.installed_match.as_deref(), Some("local-coder:9b"));
        assert_eq!(r8_16.coding.runner_up.as_ref().unwrap().id, "coding-qwen35-9b");
        assert!(!r8_16.image.supported_locally);
        assert!(r8_16.image.reason.contains("24 GB RAM"));
        assert!(r8_16.video.supported_locally);
        assert_eq!(r8_16.video.recommended.as_ref().unwrap().id, "video-wan21-1.3b-fp16");

        // 4. Mainstream8Gb with 24 GB RAM -> FLUX.1-schnell FP8 IS supported locally
        let hw8_24 = hw_for_vram_ram(8192, 24 * 1024, disk_100gb);
        let r8_24 = recommend_for_hardware(&hw8_24, &[]);
        assert!(r8_24.image.supported_locally);
        assert_eq!(r8_24.image.recommended.as_ref().unwrap().id, "image-flux1-schnell-fp8");

        // 5. Mainstream8Gb with 8 GB RAM -> neither Image nor Video supported locally
        let hw8_8 = hw_for_vram_ram(8192, 8 * 1024, disk_100gb);
        let r8_8 = recommend_for_hardware(&hw8_8, &[]);
        assert!(!r8_8.image.supported_locally);
        assert!(!r8_8.video.supported_locally);

        // 6. High12To16Gb with 16 GB RAM -> Ornith 9B + FLUX.1-schnell FP8 + Wan2.1 1.3B BF16
        let hw16 = hw_for_vram_ram(16384, 16 * 1024, disk_100gb);
        let r16 = recommend_for_hardware(&hw16, &[]);
        assert_eq!(r16.coding.recommended.as_ref().unwrap().id, "coding-ornith-9b");
        assert_eq!(r16.image.recommended.as_ref().unwrap().id, "image-flux1-schnell-fp8");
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
}
