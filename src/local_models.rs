//! Hardware-aware local model recommendations, local-vs-cloud job routing,
//! and approval-gated one-click installation for Ollama coding models.
//!
//! Every model in the verified catalog is permissively licensed (Apache-2.0 or
//! MIT) and safe for commercial use. Private jobs never leave this PC, and paid
//! cloud services always require explicit approval.

use crate::dashboard::DashboardState;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

const DEFAULT_OLLAMA_URL: &str = "http://127.0.0.1:11434";
const PREFS_FILE_NAME: &str = "local-models.json";
const COMFYUI_MANUAL_NOTE: &str = "ComfyUI one-click model download is coming next; you can download this model into ComfyUI manually today.";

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
        let cleaned_name = gpu_name.and_then(|s| {
            let trimmed = s.trim().to_string();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed)
            }
        });
        let vendor = normalize_vendor(&gpu_vendor.into(), cleaned_name.as_deref());
        let tier = VramTier::from_vram_mb(vram_mb);
        let tier_label = tier.label(cleaned_name.is_some());

        let mut honesty_notes = Vec::new();
        if tier == VramTier::CpuOnly {
            honesty_notes.push(
                "No graphics card with at least 4 GB of memory was found. Local coding runs slowly on your processor, and local images or video are not practical on this PC.".to_string(),
            );
        } else if tier < VramTier::Mainstream8Gb {
            honesty_notes.push(
                "Local video generation is not supported under 8 GB of graphics memory. Local coding and lightweight image generation can still run on this PC.".to_string(),
            );
        }

        if matches!(vendor.as_str(), "amd" | "intel" | "apple") {
            honesty_notes.push(
                "Only NVIDIA 8 GB graphics cards have been tested directly so far. Recommendations for AMD, Intel, and Apple graphics are best-effort and may need driver or runtime setup.".to_string(),
            );
        }

        if free_disk_mb == 0 {
            honesty_notes.push(
                "Free disk space could not be measured automatically. Check that you have enough room before downloading large AI models.".to_string(),
            );
        } else if free_disk_mb < 15 * 1024 {
            honesty_notes.push(format!(
                "Low free disk space ({:.1} GB free). Local AI models range from 1 GB to 24 GB each; keep at least 15 GB free for smooth downloads.",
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
    if lower.contains("nvidia") || lower.contains("geforce") || lower.contains("rtx") || lower.contains("gtx") || lower.contains("quadro") || lower.contains("tesla") {
        "nvidia".to_string()
    } else if lower.contains("amd") || lower.contains("radeon") || lower.contains("rx ") {
        "amd".to_string()
    } else if lower.contains("intel") || lower.contains("arc ") || lower.contains("iris") || lower.contains("uhd") {
        "intel".to_string()
    } else if lower.contains("apple") {
        "apple".to_string()
    } else {
        "unknown".to_string()
    }
}

/// Detect this PC's GPU, RAM, and free disk space safely without panicking.
pub fn detect_hardware(home: &Path) -> HardwareProfile {
    detect_hardware_with(detect_gpu, detect_ram_mb, || detect_free_disk_mb(home))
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
            _ => Some("Graphics Adapter".to_string()),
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
        let lower = name.to_ascii_lowercase();
        if name.is_empty()
            || lower.contains("microsoft basic display")
            || lower.contains("microsoft basic render")
            || lower.contains("microsoft remote display")
        {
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

fn detect_free_disk_mb(home: &Path) -> u64 {
    let target = home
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
        let drive = target
            .to_string_lossy()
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CatalogModel {
    pub id: String,
    pub name: String,
    pub category: ModelCategory,
    pub runtime: ModelRuntime,
    pub install_ref: String,
    pub download_gb: f64,
    pub min_vram_gb: f64,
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
}

/// Verified catalog of commercially usable, permissively licensed local models.
pub fn catalog() -> Vec<CatalogModel> {
    vec![
        // Coding (Ollama)
        CatalogModel {
            id: "coding-qwen25-1.5b".to_string(),
            name: "Qwen2.5-Coder 1.5B".to_string(),
            category: ModelCategory::Coding,
            runtime: ModelRuntime::Ollama,
            install_ref: "qwen2.5-coder:1.5b".to_string(),
            download_gb: 1.0,
            min_vram_gb: 0.0,
            recommended_ctx: Some(8192),
            kv_cache_quant: Some("q8_0".to_string()),
            keep_alive: Some("5m".to_string()),
            license: "Apache-2.0".to_string(),
            license_url: "https://huggingface.co/Qwen/Qwen2.5-Coder-1.5B-Instruct".to_string(),
            commercial_ok: true,
            tool_calling: true,
            min_tier: VramTier::CpuOnly,
            tested: false,
            note: Some("Lightweight coding model that can run on CPU-only PCs for small edits.".to_string()),
        },
        CatalogModel {
            id: "coding-qwen35-4b".to_string(),
            name: "Qwen3.5 4B".to_string(),
            category: ModelCategory::Coding,
            runtime: ModelRuntime::Ollama,
            install_ref: "qwen3.5:4b".to_string(),
            download_gb: 3.3,
            min_vram_gb: 4.0,
            recommended_ctx: Some(16384),
            kv_cache_quant: Some("q8_0".to_string()),
            keep_alive: Some("5m".to_string()),
            license: "Apache-2.0".to_string(),
            license_url: "https://huggingface.co/Qwen/Qwen3.5-4B".to_string(),
            commercial_ok: true,
            tool_calling: true,
            min_tier: VramTier::Low4Gb,
            tested: false,
            note: Some("Compact coding and tool-calling model for 4 GB to 6 GB graphics cards.".to_string()),
        },
        CatalogModel {
            id: "coding-ornith-9b".to_string(),
            name: "Ornith 1.5 9B".to_string(),
            category: ModelCategory::Coding,
            runtime: ModelRuntime::Ollama,
            install_ref: "ornith-1.5:9b".to_string(),
            download_gb: 6.6,
            min_vram_gb: 8.0,
            recommended_ctx: Some(32768),
            kv_cache_quant: Some("q8_0".to_string()),
            keep_alive: Some("5m".to_string()),
            license: "MIT".to_string(),
            license_url: "https://huggingface.co/ornith-ai/Ornith-1.5-9B".to_string(),
            commercial_ok: true,
            tool_calling: true,
            min_tier: VramTier::Mainstream8Gb,
            tested: true,
            note: Some("Tested on RTX 3050 8 GB at ~27 tokens/sec".to_string()),
        },
        CatalogModel {
            id: "coding-qwen25-7b".to_string(),
            name: "Qwen2.5-Coder 7B".to_string(),
            category: ModelCategory::Coding,
            runtime: ModelRuntime::Ollama,
            install_ref: "qwen2.5-coder:7b".to_string(),
            download_gb: 4.7,
            min_vram_gb: 6.0,
            recommended_ctx: Some(32768),
            kv_cache_quant: Some("q8_0".to_string()),
            keep_alive: Some("5m".to_string()),
            license: "Apache-2.0".to_string(),
            license_url: "https://huggingface.co/Qwen/Qwen2.5-Coder-7B-Instruct".to_string(),
            commercial_ok: true,
            tool_calling: true,
            min_tier: VramTier::Mid6Gb,
            tested: false,
            note: Some("Strong alternative coding model for 6 GB to 8 GB graphics cards.".to_string()),
        },
        CatalogModel {
            id: "coding-qwen25-14b".to_string(),
            name: "Qwen2.5-Coder 14B".to_string(),
            category: ModelCategory::Coding,
            runtime: ModelRuntime::Ollama,
            install_ref: "qwen2.5-coder:14b".to_string(),
            download_gb: 9.0,
            min_vram_gb: 12.0,
            recommended_ctx: Some(32768),
            kv_cache_quant: Some("q8_0".to_string()),
            keep_alive: Some("5m".to_string()),
            license: "Apache-2.0".to_string(),
            license_url: "https://huggingface.co/Qwen/Qwen2.5-Coder-14B-Instruct".to_string(),
            commercial_ok: true,
            tool_calling: true,
            min_tier: VramTier::High12To16Gb,
            tested: false,
            note: Some("Higher-capacity coding model for 12 GB to 16 GB graphics cards.".to_string()),
        },
        CatalogModel {
            id: "coding-qwen3-coder-30b".to_string(),
            name: "Qwen3-Coder 30B".to_string(),
            category: ModelCategory::Coding,
            runtime: ModelRuntime::Ollama,
            install_ref: "qwen3-coder:30b".to_string(),
            download_gb: 19.0,
            min_vram_gb: 20.0,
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
        },
        CatalogModel {
            id: "coding-devstral-24b".to_string(),
            name: "Devstral Small 2 24B".to_string(),
            category: ModelCategory::Coding,
            runtime: ModelRuntime::Ollama,
            install_ref: "devstral-small-2:24b".to_string(),
            download_gb: 15.0,
            min_vram_gb: 20.0,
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
        },
        CatalogModel {
            id: "coding-ornith-35b".to_string(),
            name: "Ornith 1.5 35B".to_string(),
            category: ModelCategory::Coding,
            runtime: ModelRuntime::Ollama,
            install_ref: "ornith-1.5:35b".to_string(),
            download_gb: 23.0,
            min_vram_gb: 32.0,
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
        },
        // Image (ComfyUI)
        CatalogModel {
            id: "image-sana-600m".to_string(),
            name: "Sana 600M 1024px".to_string(),
            category: ModelCategory::Image,
            runtime: ModelRuntime::Comfyui,
            install_ref: "Efficient-Large-Model/Sana_600M_1024px_diffusers".to_string(),
            download_gb: 1.2,
            min_vram_gb: 4.0,
            recommended_ctx: None,
            kv_cache_quant: None,
            keep_alive: None,
            license: "Apache-2.0".to_string(),
            license_url: "https://huggingface.co/Efficient-Large-Model/Sana_600M_1024px_diffusers"
                .to_string(),
            commercial_ok: true,
            tool_calling: false,
            min_tier: VramTier::Low4Gb,
            tested: false,
            note: Some("Compact 1024px image model for 4 GB to 6 GB graphics cards.".to_string()),
        },
        CatalogModel {
            id: "image-flux1-schnell-q4".to_string(),
            name: "FLUX.1-schnell (Q4_K_S)".to_string(),
            category: ModelCategory::Image,
            runtime: ModelRuntime::Comfyui,
            install_ref: "city96/FLUX.1-schnell-gguf::flux1-schnell-Q4_K_S.gguf".to_string(),
            download_gb: 6.8,
            min_vram_gb: 8.0,
            recommended_ctx: None,
            kv_cache_quant: None,
            keep_alive: None,
            license: "Apache-2.0".to_string(),
            license_url: "https://huggingface.co/black-forest-labs/FLUX.1-schnell".to_string(),
            commercial_ok: true,
            tool_calling: false,
            min_tier: VramTier::Mainstream8Gb,
            tested: false,
            note: Some("Fast 4-step image generation quantized to fit an 8 GB graphics card.".to_string()),
        },
        CatalogModel {
            id: "image-flux1-schnell-q8".to_string(),
            name: "FLUX.1-schnell (Q8_0)".to_string(),
            category: ModelCategory::Image,
            runtime: ModelRuntime::Comfyui,
            install_ref: "city96/FLUX.1-schnell-gguf::flux1-schnell-Q8_0.gguf".to_string(),
            download_gb: 12.7,
            min_vram_gb: 12.0,
            recommended_ctx: None,
            kv_cache_quant: None,
            keep_alive: None,
            license: "Apache-2.0".to_string(),
            license_url: "https://huggingface.co/black-forest-labs/FLUX.1-schnell".to_string(),
            commercial_ok: true,
            tool_calling: false,
            min_tier: VramTier::High12To16Gb,
            tested: false,
            note: Some("Higher-precision FLUX.1-schnell for 12 GB to 16 GB graphics cards.".to_string()),
        },
        CatalogModel {
            id: "image-flux1-schnell-f16".to_string(),
            name: "FLUX.1-schnell (F16)".to_string(),
            category: ModelCategory::Image,
            runtime: ModelRuntime::Comfyui,
            install_ref: "city96/FLUX.1-schnell-gguf::flux1-schnell-F16.gguf".to_string(),
            download_gb: 23.8,
            min_vram_gb: 24.0,
            recommended_ctx: None,
            kv_cache_quant: None,
            keep_alive: None,
            license: "Apache-2.0".to_string(),
            license_url: "https://huggingface.co/black-forest-labs/FLUX.1-schnell".to_string(),
            commercial_ok: true,
            tool_calling: false,
            min_tier: VramTier::Enthusiast24Gb,
            tested: false,
            note: Some("Full-precision FLUX.1-schnell for 24 GB+ graphics cards.".to_string()),
        },
        // Video (ComfyUI)
        CatalogModel {
            id: "video-wan21-1.3b-fp16".to_string(),
            name: "Wan2.1 1.3B (480p)".to_string(),
            category: ModelCategory::Video,
            runtime: ModelRuntime::Comfyui,
            install_ref: "Comfy-Org/Wan_2.1_ComfyUI_repackaged::split_files/diffusion_models/wan2.1_t2v_1.3B_fp16.safetensors".to_string(),
            download_gb: 8.1,
            min_vram_gb: 8.0,
            recommended_ctx: None,
            kv_cache_quant: None,
            keep_alive: None,
            license: "Apache-2.0".to_string(),
            license_url: "https://huggingface.co/Wan-AI/Wan2.1-T2V-1.3B".to_string(),
            commercial_ok: true,
            tool_calling: false,
            min_tier: VramTier::Mainstream8Gb,
            tested: false,
            note: Some("Short 480p local video generation for 8 GB graphics cards.".to_string()),
        },
        CatalogModel {
            id: "video-wan21-1.3b-bf16".to_string(),
            name: "Wan2.1 1.3B BF16 (480p)".to_string(),
            category: ModelCategory::Video,
            runtime: ModelRuntime::Comfyui,
            install_ref: "Comfy-Org/Wan_2.1_ComfyUI_repackaged::split_files/diffusion_models/wan2.1_t2v_1.3B_bf16.safetensors".to_string(),
            download_gb: 8.1,
            min_vram_gb: 12.0,
            recommended_ctx: None,
            kv_cache_quant: None,
            keep_alive: None,
            license: "Apache-2.0".to_string(),
            license_url: "https://huggingface.co/Wan-AI/Wan2.1-T2V-1.3B".to_string(),
            commercial_ok: true,
            tool_calling: false,
            min_tier: VramTier::High12To16Gb,
            tested: false,
            note: Some("BF16 480p local video generation for 12 GB to 16 GB graphics cards.".to_string()),
        },
        CatalogModel {
            id: "video-wan21-14b-fp8".to_string(),
            name: "Wan2.1 14B FP8 (480p/720p)".to_string(),
            category: ModelCategory::Video,
            runtime: ModelRuntime::Comfyui,
            install_ref: "Comfy-Org/Wan_2.1_ComfyUI_repackaged::split_files/diffusion_models/wan2.1_t2v_14B_fp8_e4m3fn.safetensors".to_string(),
            download_gb: 19.5,
            min_vram_gb: 24.0,
            recommended_ctx: None,
            kv_cache_quant: None,
            keep_alive: None,
            license: "Apache-2.0".to_string(),
            license_url: "https://huggingface.co/Wan-AI/Wan2.1-T2V-14B".to_string(),
            commercial_ok: true,
            tool_calling: false,
            min_tier: VramTier::Enthusiast24Gb,
            tested: false,
            note: Some("Higher-quality 480p/720p local video generation for 24 GB+ graphics cards.".to_string()),
        },
    ]
}

fn find_model(id: &str) -> Option<CatalogModel> {
    catalog().into_iter().find(|m| m.id == id)
}

fn needed_disk_mb(download_gb: f64) -> u64 {
    ((download_gb + 2.0) * 1024.0).ceil() as u64
}

fn is_ollama_tag_installed(installed_ollama: &[String], install_ref: &str) -> bool {
    let wanted = install_ref.trim().to_ascii_lowercase();
    installed_ollama
        .iter()
        .any(|tag| tag.trim().to_ascii_lowercase() == wanted)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CategoryRecommendation {
    pub category: String,
    pub supported_locally: bool,
    pub recommended: Option<CatalogModel>,
    pub runner_up: Option<CatalogModel>,
    pub installed: bool,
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

    let (installed, enough_disk, can_one_click_install, install_note) = match &recommended {
        Some(model) => {
            let installed = model.runtime == ModelRuntime::Ollama
                && is_ollama_tag_installed(installed_ollama, &model.install_ref);
            let needed = needed_disk_mb(model.download_gb);
            let enough_disk = if hw.free_disk_mb == 0 {
                let disk_note = "Free disk space could not be measured; make sure you have enough room before downloading.".to_string();
                base_warning = Some(match base_warning {
                    Some(w) => format!("{w} {disk_note}"),
                    None => disk_note,
                });
                false
            } else if hw.free_disk_mb < needed {
                let disk_note = format!(
                    "Needs about {:.1} GB free (including 2 GB headroom), but only {:.1} GB is free on this disk.",
                    model.download_gb + 2.0,
                    hw.free_disk_mb as f64 / 1024.0
                );
                base_warning = Some(match base_warning {
                    Some(w) => format!("{w} {disk_note}"),
                    None => disk_note,
                });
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
            (installed, enough_disk, can_one_click, note)
        }
        None => (false, hw.free_disk_mb > 0, false, None),
    };

    CategoryRecommendation {
        category: category.as_str().to_string(),
        supported_locally,
        recommended,
        runner_up,
        installed,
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
            Some("coding-qwen25-1.5b"),
            None,
            "Best fit for a CPU-only PC: small enough to run in regular RAM for light coding questions.".to_string(),
            Some("Runs on your processor without a graphics card, so replies will be slow. For larger coding jobs that are not private, free cloud AI is much faster.".to_string()),
        ),
        VramTier::Low4Gb => (
            Some("coding-qwen35-4b"),
            Some("coding-qwen25-1.5b"),
            "Best fit for a 4 GB graphics card: supports tool calling with a 16K context window.".to_string(),
            None,
        ),
        VramTier::Mid6Gb => (
            Some("coding-qwen35-4b"),
            Some("coding-qwen25-7b"),
            "Best fit for a 6 GB graphics card: leaves comfortable headroom for context and tools.".to_string(),
            None,
        ),
        VramTier::Mainstream8Gb => (
            Some("coding-ornith-9b"),
            Some("coding-qwen25-7b"),
            "Best fit for an 8 GB graphics card: MIT-licensed, 32K context, tested on RTX 3050 8 GB at ~27 tokens/sec.".to_string(),
            None,
        ),
        VramTier::High12To16Gb => (
            Some("coding-qwen25-14b"),
            Some("coding-ornith-9b"),
            "Best fit for 12-16 GB graphics memory: stronger multi-file coding and reasoning with 32K context.".to_string(),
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
            "Best fit for 32 GB+ graphics memory: large MIT-licensed coding model with a 64K context window.".to_string(),
            None,
        ),
    };

    let (image_rec, image_ru, image_reason, image_warn) = match hw.tier {
        VramTier::CpuOnly => (
            None,
            None,
            "Local image generation needs a graphics card with at least 4 GB of memory.".to_string(),
            Some("Not practical on a CPU-only PC. Use a free or approved online image service for non-private work, or a PC with at least a 4 GB graphics card.".to_string()),
        ),
        VramTier::Low4Gb | VramTier::Mid6Gb => (
            Some("image-sana-600m"),
            None,
            format!("Lightweight 1024px image model sized for your {}. {COMFYUI_MANUAL_NOTE}", hw.tier_label),
            None,
        ),
        VramTier::Mainstream8Gb => (
            Some("image-flux1-schnell-q4"),
            Some("image-sana-600m"),
            format!("Fast 4-step FLUX.1-schnell (Q4_K_S) fits in 8 GB of graphics memory. {COMFYUI_MANUAL_NOTE}"),
            None,
        ),
        VramTier::High12To16Gb => (
            Some("image-flux1-schnell-q8"),
            Some("image-flux1-schnell-q4"),
            format!("Higher-precision FLUX.1-schnell (Q8_0) fits cleanly in 12-16 GB of graphics memory. {COMFYUI_MANUAL_NOTE}"),
            None,
        ),
        VramTier::Enthusiast24Gb | VramTier::Workstation32GbPlus => (
            Some("image-flux1-schnell-f16"),
            Some("image-flux1-schnell-q8"),
            format!("Full-precision FLUX.1-schnell (F16) fits comfortably in 24 GB+ graphics memory. {COMFYUI_MANUAL_NOTE}"),
            None,
        ),
    };

    let (video_rec, video_ru, video_reason, video_warn) = match hw.tier {
        VramTier::CpuOnly | VramTier::Low4Gb | VramTier::Mid6Gb => (
            None,
            None,
            "Local video generation needs at least 8 GB of graphics memory.".to_string(),
            Some("Your current hardware has under 8 GB of graphics memory, so local video generation is not supported on this PC.".to_string()),
        ),
        VramTier::Mainstream8Gb => (
            Some("video-wan21-1.3b-fp16"),
            None,
            format!("Short 480p video generation sized for an 8 GB graphics card. {COMFYUI_MANUAL_NOTE}"),
            None,
        ),
        VramTier::High12To16Gb => (
            Some("video-wan21-1.3b-bf16"),
            Some("video-wan21-1.3b-fp16"),
            format!("BF16 480p video generation sized for 12-16 GB of graphics memory. {COMFYUI_MANUAL_NOTE}"),
            None,
        ),
        VramTier::Enthusiast24Gb | VramTier::Workstation32GbPlus => (
            Some("video-wan21-14b-fp8"),
            Some("video-wan21-1.3b-bf16"),
            format!("Higher-detail 480p/720p Wan2.1 14B FP8 video generation for 24 GB+ graphics memory. {COMFYUI_MANUAL_NOTE}"),
            None,
        ),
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
        ModelCategory::Video => "This job is private, so OSminiAI will never send it online. Your current hardware cannot run local video generation (needs at least 8 GB of graphics memory).".to_string(),
        ModelCategory::Image => "This job is private, so OSminiAI will never send it online. Your current hardware cannot run local image generation (needs a graphics card with at least 4 GB of memory).".to_string(),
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
                let mut warning = cat.warning.clone();
                if req.complexity == JobComplexity::Heavy && hw.tier <= VramTier::Mid6Gb {
                    let tight = "This is a heavy job for your current graphics memory, so local replies may be slower than online AI.".to_string();
                    warning = Some(match warning {
                        Some(w) => format!("{w} {tight}"),
                        None => tight,
                    });
                }
                RouteDecision {
                    target: RouteTarget::Local,
                    category: req.category,
                    model: cat.recommended.clone(),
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
                            needs_install: false,
                            needs_confirmation: false,
                            reason: "Heavy coding on 4-6 GB graphics memory is faster in free cloud AI. Choose 'Prefer this PC' if you want to keep it local.".to_string(),
                            warning: None,
                        };
                    }
                    let mut warning = cat.warning.clone();
                    if req.complexity == JobComplexity::Heavy && hw.tier <= VramTier::Mid6Gb {
                        let note = "Heavy coding may be tight on 4-6 GB graphics memory.".to_string();
                        warning = Some(match warning {
                            Some(w) => format!("{w} {note}"),
                            None => note,
                        });
                    }
                    RouteDecision {
                        target: RouteTarget::Local,
                        category: req.category,
                        model: cat.recommended.clone(),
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
                        needs_install: !cat.installed,
                        needs_confirmation: false,
                        reason: "Light coding can run locally on your CPU with Qwen2.5-Coder 1.5B.".to_string(),
                        warning: cat.warning.clone().or_else(|| {
                            Some("Running on CPU without a graphics card will be slow.".to_string())
                        }),
                    }
                } else if req.free_cloud_available {
                    RouteDecision {
                        target: RouteTarget::FreeCloud,
                        category: req.category,
                        model: None,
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
                        needs_install: !cat.installed,
                        needs_confirmation: false,
                        reason: "No free cloud service is configured, so this coding job will run locally on your CPU.".to_string(),
                        warning: Some("Running coding models on a CPU-only PC is slow, especially for standard or heavy tasks.".to_string()),
                    }
                }
            }
            ModelCategory::Image => {
                if hw.tier >= VramTier::Low4Gb {
                    RouteDecision {
                        target: RouteTarget::Local,
                        category: req.category,
                        model: cat.recommended.clone(),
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
                        needs_install: false,
                        needs_confirmation: false,
                        reason: "Local image generation is not practical on a CPU-only PC, so OSminiAI chose free cloud AI for this non-private job.".to_string(),
                        warning: None,
                    }
                } else if req.paid_cloud_available {
                    paid_or_approval(
                        req,
                        "Local image generation is not practical on a CPU-only PC; routing to your approved paid cloud service.".to_string(),
                        "Local image generation is not practical on a CPU-only PC, and only a paid cloud service is configured. Approve paid cloud charges to continue.".to_string(),
                    )
                } else {
                    RouteDecision {
                        target: RouteTarget::Local,
                        category: req.category,
                        model: None,
                        needs_install: false,
                        needs_confirmation: false,
                        reason: "Local image generation needs a graphics card with at least 4 GB of memory, and no online image service is configured.".to_string(),
                        warning: cat.warning.clone(),
                    }
                }
            }
            ModelCategory::Video => {
                if hw.tier >= VramTier::Mainstream8Gb {
                    RouteDecision {
                        target: RouteTarget::Local,
                        category: req.category,
                        model: cat.recommended.clone(),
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
                        needs_install: false,
                        needs_confirmation: false,
                        reason: "Local video generation needs at least 8 GB of graphics memory, so OSminiAI chose free cloud AI for this non-private job.".to_string(),
                        warning: None,
                    }
                } else if req.paid_cloud_available {
                    paid_or_approval(
                        req,
                        "Local video generation needs at least 8 GB of graphics memory; routing to your approved paid cloud service.".to_string(),
                        "Local video generation needs at least 8 GB of graphics memory, and only a paid cloud service is configured. Approve paid cloud charges to continue.".to_string(),
                    )
                } else {
                    RouteDecision {
                        target: RouteTarget::Local,
                        category: req.category,
                        model: None,
                        needs_install: false,
                        needs_confirmation: false,
                        reason: "Local video generation needs at least 8 GB of graphics memory, and no online video service is configured.".to_string(),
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
// Ollama probing & approval-gated one-click install
// ---------------------------------------------------------------------------

async fn probe_ollama_tags(ollama_base: &str) -> (bool, Vec<String>) {
    let Ok(client) = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_millis(1500))
        .build()
    else {
        return (false, Vec::new());
    };
    let url = format!("{}/api/tags", ollama_base.trim_end_matches('/'));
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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstallRequest {
    pub model_id: String,
    #[serde(default)]
    pub approved: bool,
    #[serde(default)]
    pub ollama_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstallResponse {
    pub status: String,
    pub needs_approval: bool,
    pub model: CatalogModel,
    pub free_disk_gb: f64,
    pub enough_disk: bool,
    pub message: String,
}

pub async fn install_model(
    home: &Path,
    req: InstallRequest,
) -> Result<InstallResponse, (StatusCode, String)> {
    let home_buf = home.to_path_buf();
    let hw = tokio::task::spawn_blocking(move || detect_hardware(&home_buf))
        .await
        .unwrap_or_else(|_| HardwareProfile::from_specs(None, "none", 0, 0, 0));
    let ollama_base = req
        .ollama_url
        .clone()
        .filter(|u| !u.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_OLLAMA_URL.to_string());
    install_model_with(req, &hw, &ollama_base).await
}

pub async fn install_model_with(
    req: InstallRequest,
    hw: &HardwareProfile,
    ollama_base: &str,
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
        let message = format!(
            "Approve to download {} ({:.1} GB, {} license) into Ollama on this PC.",
            model.name, model.download_gb, model.license
        );
        return Ok(InstallResponse {
            status: "needs_approval".to_string(),
            needs_approval: true,
            model,
            free_disk_gb,
            enough_disk,
            message,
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

    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(600))
        .build()
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Could not prepare local download client: {e}"),
            )
        })?;

    let pull_url = format!("{}/api/pull", ollama_base.trim_end_matches('/'));
    let resp = client
        .post(&pull_url)
        .json(&json!({
            "name": model.install_ref,
            "stream": false,
        }))
        .send()
        .await
        .map_err(|e| {
            (
                StatusCode::BAD_GATEWAY,
                format!(
                    "Could not reach Ollama at {}. Make sure the Ollama app is open and running, then try again. ({e})",
                    ollama_base.trim_end_matches('/')
                ),
            )
        })?;

    let status = resp.status();
    let body_text = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        let preview = body_text.trim();
        return Err((
            StatusCode::BAD_GATEWAY,
            format!(
                "Ollama could not download {} (HTTP {}){}",
                model.name,
                status.as_u16(),
                if preview.is_empty() {
                    String::new()
                } else {
                    format!(": {preview}")
                }
            ),
        ));
    }

    if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&body_text) {
        if let Some(err_msg) = parsed.get("error").and_then(|v| v.as_str()) {
            if !err_msg.trim().is_empty() {
                return Err((
                    StatusCode::BAD_GATEWAY,
                    format!("Ollama reported an error while downloading {}: {err_msg}", model.name),
                ));
            }
        }
    }

    let ctx = model.recommended_ctx.unwrap_or(8192);
    let message = format!(
        "Installed {} into Ollama (recommended settings: {} context, Q8 KV cache, 5m keep-alive).",
        model.name, ctx
    );
    Ok(InstallResponse {
        status: "installed".to_string(),
        needs_approval: false,
        model,
        free_disk_gb,
        enough_disk: hw.free_disk_mb == 0 || enough_disk,
        message,
    })
}

// ---------------------------------------------------------------------------
// Axum HTTP handlers
// ---------------------------------------------------------------------------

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

pub async fn api_recommendations(State(state): State<DashboardState>) -> Json<RecommendationsResponse> {
    let home = state.kernel.config().home.clone();
    let home_for_hw = home.clone();
    let (hw, (ollama_running, installed_ollama)) = tokio::join!(
        async move {
            tokio::task::spawn_blocking(move || detect_hardware(&home_for_hw))
                .await
                .unwrap_or_else(|_| HardwareProfile::from_specs(None, "none", 0, 0, 0))
        },
        probe_ollama_tags(DEFAULT_OLLAMA_URL),
    );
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
        None => probe_ollama_tags(DEFAULT_OLLAMA_URL).await.1,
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

// ---------------------------------------------------------------------------
// Unit & integration tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    };
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn hw_for_vram(vram_mb: u64, free_disk_mb: u64) -> HardwareProfile {
        let (name, vendor) = if vram_mb == 0 {
            (None, "none")
        } else {
            (Some(format!("NVIDIA Test GPU {vram_mb}MB")), "nvidia")
        };
        HardwareProfile::from_specs(name, vendor, vram_mb, 32 * 1024, free_disk_mb)
    }

    #[test]
    fn catalog_all_models_are_permissive_and_commercial_ok() {
        let items = catalog();
        assert_eq!(items.len(), 15, "expected 8 coding + 4 image + 3 video models");
        for model in &items {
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
            } else {
                assert_eq!(model.runtime, ModelRuntime::Comfyui);
            }
        }
    }

    #[test]
    fn all_seven_vram_tiers_recommendations_and_honesty_notes() {
        let disk_100gb = 100 * 1024;

        // 1. CpuOnly
        let hw0 = hw_for_vram(0, disk_100gb);
        assert_eq!(hw0.tier, VramTier::CpuOnly);
        assert!(!hw0.honesty_notes.is_empty());
        let r0 = recommend_for_hardware(&hw0, &[]);
        assert_eq!(r0.coding.recommended.as_ref().unwrap().id, "coding-qwen25-1.5b");
        assert!(r0.coding.warning.is_some());
        assert!(!r0.image.supported_locally);
        assert!(r0.image.recommended.is_none());
        assert!(r0.image.warning.is_some());
        assert!(!r0.video.supported_locally);
        assert!(r0.video.warning.is_some());

        // 2. Low4Gb
        let hw4 = hw_for_vram(4096, disk_100gb);
        assert_eq!(hw4.tier, VramTier::Low4Gb);
        assert!(hw4.honesty_notes.iter().any(|n| n.contains("8 GB")));
        let r4 = recommend_for_hardware(&hw4, &[]);
        assert_eq!(r4.coding.recommended.as_ref().unwrap().id, "coding-qwen35-4b");
        assert_eq!(r4.image.recommended.as_ref().unwrap().id, "image-sana-600m");
        assert!(!r4.video.supported_locally);
        assert!(r4.video.warning.is_some());

        // 3. Mid6Gb
        let hw6 = hw_for_vram(6144, disk_100gb);
        assert_eq!(hw6.tier, VramTier::Mid6Gb);
        let r6 = recommend_for_hardware(&hw6, &[]);
        assert_eq!(r6.coding.recommended.as_ref().unwrap().id, "coding-qwen35-4b");
        assert_eq!(r6.coding.runner_up.as_ref().unwrap().id, "coding-qwen25-7b");
        assert_eq!(r6.image.recommended.as_ref().unwrap().id, "image-sana-600m");
        assert!(!r6.video.supported_locally);

        // 4. Mainstream8Gb
        let hw8 = hw_for_vram(8192, disk_100gb);
        assert_eq!(hw8.tier, VramTier::Mainstream8Gb);
        let r8 = recommend_for_hardware(&hw8, &["ornith-1.5:9b".to_string()]);
        assert_eq!(r8.coding.recommended.as_ref().unwrap().id, "coding-ornith-9b");
        assert!(r8.coding.recommended.as_ref().unwrap().tested);
        assert!(r8.coding.installed);
        assert!(r8.coding.can_one_click_install);
        assert_eq!(r8.coding.runner_up.as_ref().unwrap().id, "coding-qwen25-7b");
        assert_eq!(r8.image.recommended.as_ref().unwrap().id, "image-flux1-schnell-q4");
        assert!(!r8.image.can_one_click_install);
        assert_eq!(r8.video.recommended.as_ref().unwrap().id, "video-wan21-1.3b-fp16");
        assert!(!r8.video.can_one_click_install);

        // 5. High12To16Gb
        let hw16 = hw_for_vram(16384, disk_100gb);
        assert_eq!(hw16.tier, VramTier::High12To16Gb);
        let r16 = recommend_for_hardware(&hw16, &[]);
        assert_eq!(r16.coding.recommended.as_ref().unwrap().id, "coding-qwen25-14b");
        assert_eq!(r16.image.recommended.as_ref().unwrap().id, "image-flux1-schnell-q8");
        assert_eq!(r16.video.recommended.as_ref().unwrap().id, "video-wan21-1.3b-bf16");

        // 6. Enthusiast24Gb
        let hw24 = hw_for_vram(24576, disk_100gb);
        assert_eq!(hw24.tier, VramTier::Enthusiast24Gb);
        let r24 = recommend_for_hardware(&hw24, &[]);
        assert_eq!(r24.coding.recommended.as_ref().unwrap().id, "coding-qwen3-coder-30b");
        assert_eq!(r24.coding.runner_up.as_ref().unwrap().id, "coding-devstral-24b");
        assert_eq!(r24.image.recommended.as_ref().unwrap().id, "image-flux1-schnell-f16");
        assert_eq!(r24.video.recommended.as_ref().unwrap().id, "video-wan21-14b-fp8");

        // 7. Workstation32GbPlus
        let hw32 = hw_for_vram(32768, disk_100gb);
        assert_eq!(hw32.tier, VramTier::Workstation32GbPlus);
        let r32 = recommend_for_hardware(&hw32, &[]);
        assert_eq!(r32.coding.recommended.as_ref().unwrap().id, "coding-ornith-35b");
        assert_eq!(r32.image.recommended.as_ref().unwrap().id, "image-flux1-schnell-f16");
        assert_eq!(r32.video.recommended.as_ref().unwrap().id, "video-wan21-14b-fp8");
    }

    #[test]
    fn honesty_notes_for_non_nvidia_and_low_disk() {
        let hw = HardwareProfile::from_specs(
            Some("AMD Radeon RX 7800 XT".to_string()),
            "amd",
            16384,
            32768,
            8 * 1024,
        );
        assert!(hw.honesty_notes.iter().any(|n| n.contains("NVIDIA 8 GB")));
        assert!(hw.honesty_notes.iter().any(|n| n.contains("disk space")));
        let recs = recommend_for_hardware(&hw, &[]);
        assert!(!recs.coding.enough_disk);
    }

    #[test]
    fn detect_hardware_with_injectable_probes() {
        let hw = detect_hardware_with(
            || (Some("NVIDIA RTX 3050".to_string()), "nvidia".to_string(), 8192),
            || 16384,
            || 50 * 1024,
        );
        assert_eq!(hw.tier, VramTier::Mainstream8Gb);
        assert_eq!(hw.gpu_vendor, "nvidia");
        assert_eq!(hw.ram_mb, 16384);
        assert_eq!(hw.free_disk_mb, 50 * 1024);
    }

    #[test]
    fn router_private_never_leaves_pc_even_with_force_cloud() {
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
                installed_ollama: vec![],
            },
        );
        assert_eq!(decision.target, RouteTarget::Local);
        assert!(decision.needs_install);
        assert_eq!(decision.model.as_ref().unwrap().install_ref, "ornith-1.5:9b");

        // Private video on 4 GB VRAM must return BlockedPrivacy (never cloud).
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
        assert!(blocked.reason.contains("8 GB"));
    }

    #[test]
    fn router_paid_cloud_requires_explicit_approval() {
        let hw0 = hw_for_vram(0, 100 * 1024);
        let unapproved = route_job(
            &hw0,
            &RouteRequest {
                category: ModelCategory::Video,
                privacy: PrivacyLevel::Public,
                override_mode: RouteOverride::Auto,
                complexity: JobComplexity::Standard,
                paid_cloud_approved: false,
                free_cloud_available: false,
                paid_cloud_available: true,
                installed_ollama: vec![],
            },
        );
        assert_eq!(unapproved.target, RouteTarget::NeedsPaidApproval);
        assert!(unapproved.needs_confirmation);

        let approved = route_job(
            &hw0,
            &RouteRequest {
                category: ModelCategory::Video,
                privacy: PrivacyLevel::Public,
                override_mode: RouteOverride::Auto,
                complexity: JobComplexity::Standard,
                paid_cloud_approved: true,
                free_cloud_available: false,
                paid_cloud_available: true,
                installed_ollama: vec![],
            },
        );
        assert_eq!(approved.target, RouteTarget::PaidCloud);
    }

    #[test]
    fn router_auto_on_cpu_only_and_8gb_gpu() {
        let hw0 = hw_for_vram(0, 100 * 1024);
        let img = route_job(
            &hw0,
            &RouteRequest {
                category: ModelCategory::Image,
                privacy: PrivacyLevel::Public,
                override_mode: RouteOverride::Auto,
                complexity: JobComplexity::Standard,
                paid_cloud_approved: false,
                free_cloud_available: true,
                paid_cloud_available: false,
                installed_ollama: vec![],
            },
        );
        assert_eq!(img.target, RouteTarget::FreeCloud);

        let heavy_code = route_job(
            &hw0,
            &RouteRequest {
                category: ModelCategory::Coding,
                privacy: PrivacyLevel::Public,
                override_mode: RouteOverride::Auto,
                complexity: JobComplexity::Heavy,
                paid_cloud_approved: false,
                free_cloud_available: true,
                paid_cloud_available: false,
                installed_ollama: vec![],
            },
        );
        assert_eq!(heavy_code.target, RouteTarget::FreeCloud);

        let light_code = route_job(
            &hw0,
            &RouteRequest {
                category: ModelCategory::Coding,
                privacy: PrivacyLevel::Public,
                override_mode: RouteOverride::Auto,
                complexity: JobComplexity::Light,
                paid_cloud_approved: false,
                free_cloud_available: true,
                paid_cloud_available: false,
                installed_ollama: vec![],
            },
        );
        assert_eq!(light_code.target, RouteTarget::Local);
        assert!(light_code.warning.is_some());

        // 8 GB GPU routes coding, image, and video locally.
        let hw8 = hw_for_vram(8192, 100 * 1024);
        let c8 = route_job(
            &hw8,
            &RouteRequest {
                category: ModelCategory::Coding,
                privacy: PrivacyLevel::Public,
                override_mode: RouteOverride::Auto,
                complexity: JobComplexity::Standard,
                paid_cloud_approved: false,
                free_cloud_available: true,
                paid_cloud_available: true,
                installed_ollama: vec!["ornith-1.5:9b".to_string()],
            },
        );
        assert_eq!(c8.target, RouteTarget::Local);
        assert!(!c8.needs_install);
        assert_eq!(c8.model.as_ref().unwrap().install_ref, "ornith-1.5:9b");

        let i8 = route_job(
            &hw8,
            &RouteRequest {
                category: ModelCategory::Image,
                privacy: PrivacyLevel::Public,
                override_mode: RouteOverride::Auto,
                complexity: JobComplexity::Standard,
                paid_cloud_approved: false,
                free_cloud_available: true,
                paid_cloud_available: true,
                installed_ollama: vec![],
            },
        );
        assert_eq!(i8.target, RouteTarget::Local);
        assert_eq!(i8.model.as_ref().unwrap().id, "image-flux1-schnell-q4");

        let v8 = route_job(
            &hw8,
            &RouteRequest {
                category: ModelCategory::Video,
                privacy: PrivacyLevel::Public,
                override_mode: RouteOverride::Auto,
                complexity: JobComplexity::Standard,
                paid_cloud_approved: false,
                free_cloud_available: true,
                paid_cloud_available: true,
                installed_ollama: vec![],
            },
        );
        assert_eq!(v8.target, RouteTarget::Local);
        assert_eq!(v8.model.as_ref().unwrap().id, "video-wan21-1.3b-fp16");
    }

    #[test]
    fn router_public_overrides_force_local_and_force_cloud() {
        let hw4 = hw_for_vram(4096, 100 * 1024);
        let forced_local = route_job(
            &hw4,
            &RouteRequest {
                category: ModelCategory::Coding,
                privacy: PrivacyLevel::Public,
                override_mode: RouteOverride::ForceLocal,
                complexity: JobComplexity::Heavy,
                paid_cloud_approved: false,
                free_cloud_available: true,
                paid_cloud_available: false,
                installed_ollama: vec![],
            },
        );
        assert_eq!(forced_local.target, RouteTarget::Local);
        assert!(forced_local.warning.is_some());

        let hw8 = hw_for_vram(8192, 100 * 1024);
        let forced_cloud = route_job(
            &hw8,
            &RouteRequest {
                category: ModelCategory::Coding,
                privacy: PrivacyLevel::Public,
                override_mode: RouteOverride::ForceCloud,
                complexity: JobComplexity::Standard,
                paid_cloud_approved: false,
                free_cloud_available: true,
                paid_cloud_available: false,
                installed_ollama: vec![],
            },
        );
        assert_eq!(forced_cloud.target, RouteTarget::FreeCloud);
    }

    #[test]
    fn prefs_roundtrip() {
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
    }

    #[test]
    fn parse_nvidia_smi_output_handles_standard_and_fractional_mb() {
        let parsed = parse_nvidia_smi_line("NVIDIA GeForce RTX 3050, 8192\n").unwrap();
        assert_eq!(parsed.0, "NVIDIA GeForce RTX 3050");
        assert_eq!(parsed.1, 8192);
        assert!(parse_nvidia_smi_line("   \n").is_none());
    }

    #[test]
    fn router_unclear_privacy_prefers_local_and_never_auto_paid() {
        let hw8 = hw_for_vram(8192, 100 * 1024);
        let local_unclear = route_job(
            &hw8,
            &RouteRequest {
                category: ModelCategory::Coding,
                privacy: PrivacyLevel::Unclear,
                override_mode: RouteOverride::Auto,
                complexity: JobComplexity::Standard,
                paid_cloud_approved: true,
                free_cloud_available: true,
                paid_cloud_available: true,
                installed_ollama: vec![],
            },
        );
        assert_eq!(local_unclear.target, RouteTarget::Local);
        assert!(local_unclear.needs_confirmation);

        let hw0 = hw_for_vram(0, 100 * 1024);
        let paid_unclear = route_job(
            &hw0,
            &RouteRequest {
                category: ModelCategory::Video,
                privacy: PrivacyLevel::Unclear,
                override_mode: RouteOverride::Auto,
                complexity: JobComplexity::Standard,
                paid_cloud_approved: true,
                free_cloud_available: false,
                paid_cloud_available: true,
                installed_ollama: vec![],
            },
        );
        assert_eq!(paid_unclear.target, RouteTarget::NeedsPaidApproval);
        assert!(paid_unclear.needs_confirmation);
    }

    async fn spawn_mock_ollama() -> (String, Arc<AtomicUsize>, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let bodies = Arc::new(Mutex::new(Vec::<String>::new()));
        let hits_bg = Arc::clone(&hits);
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
                            if let Some(pos) = raw_bytes
                                .windows(4)
                                .position(|w| w == b"\r\n\r\n")
                            {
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
                    if raw.starts_with("POST /api/pull ") {
                        hits_req.fetch_add(1, Ordering::SeqCst);
                        if let Some(end) = header_end {
                            let body_slice = &raw_bytes[end..(end + content_len).min(raw_bytes.len())];
                            bodies_req
                                .lock()
                                .unwrap()
                                .push(String::from_utf8_lossy(body_slice).to_string());
                        }
                    }
                    let resp_body = r#"{"status":"success"}"#;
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

        (format!("http://{addr}"), hits, bodies)
    }

    #[tokio::test]
    async fn install_approval_gate_validation_and_mock_pull() {
        let (base_url, hits, bodies) = spawn_mock_ollama().await;
        let hw_ok = hw_for_vram(8192, 50 * 1024);

        // 1. approved: false returns needs_approval and does NOT hit /api/pull.
        let preview = install_model_with(
            InstallRequest {
                model_id: "coding-ornith-9b".to_string(),
                approved: false,
                ollama_url: None,
            },
            &hw_ok,
            &base_url,
        )
        .await
        .unwrap();
        assert_eq!(preview.status, "needs_approval");
        assert!(preview.needs_approval);
        assert!(preview.enough_disk);
        assert_eq!(hits.load(Ordering::SeqCst), 0);

        // 2. Unknown model_id is rejected with 400.
        let unknown = install_model_with(
            InstallRequest {
                model_id: "not-a-real-model".to_string(),
                approved: true,
                ollama_url: None,
            },
            &hw_ok,
            &base_url,
        )
        .await;
        assert_eq!(unknown.unwrap_err().0, StatusCode::BAD_REQUEST);
        assert_eq!(hits.load(Ordering::SeqCst), 0);

        // 3. Non-Ollama (ComfyUI) model is rejected with 400 in Batch 1.
        let comfy = install_model_with(
            InstallRequest {
                model_id: "image-flux1-schnell-q4".to_string(),
                approved: true,
                ollama_url: None,
            },
            &hw_ok,
            &base_url,
        )
        .await;
        assert_eq!(comfy.unwrap_err().0, StatusCode::BAD_REQUEST);
        assert_eq!(hits.load(Ordering::SeqCst), 0);

        // 4. Insufficient disk space is rejected with 400 and does NOT hit /api/pull.
        let hw_tight = hw_for_vram(8192, 3 * 1024);
        let low_disk = install_model_with(
            InstallRequest {
                model_id: "coding-ornith-9b".to_string(),
                approved: true,
                ollama_url: None,
            },
            &hw_tight,
            &base_url,
        )
        .await;
        assert_eq!(low_disk.unwrap_err().0, StatusCode::BAD_REQUEST);
        assert_eq!(hits.load(Ordering::SeqCst), 0);

        // 5. approved: true with enough disk hits /api/pull with exact tag and returns installed.
        let installed = install_model_with(
            InstallRequest {
                model_id: "coding-ornith-9b".to_string(),
                approved: true,
                ollama_url: None,
            },
            &hw_ok,
            &base_url,
        )
        .await
        .unwrap();
        assert_eq!(installed.status, "installed");
        assert!(!installed.needs_approval);
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        let captured = bodies.lock().unwrap();
        assert_eq!(captured.len(), 1);
        let sent: serde_json::Value = serde_json::from_str(&captured[0]).unwrap();
        assert_eq!(sent["name"], "ornith-1.5:9b");
        assert_eq!(sent["stream"], false);
    }
}
