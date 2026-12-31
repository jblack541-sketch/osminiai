use crate::adapters::discover::{load_adapter_config, save_adapter_config, CustomAdapterConfig};
use crate::error::{OsMiniError, Result};
use crate::kernel::Kernel;
use globset::Glob;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{BufReader, Cursor, Read};
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

const MAX_DOWNLOAD_BYTES: u64 = 512 * 1024 * 1024;
const MAX_LARGE_DOWNLOAD_BYTES: u64 = 3 * 1024 * 1024 * 1024;
const MAX_NAME_LEN: usize = 64;
const MANIFEST_NAME: &str = "osminiai-tool.json";
const DOWNLOAD_TIMEOUT_SECS: u64 = 300;
const STREAM_DOWNLOAD_TIMEOUT_SECS: u64 = 900;
const NODEJS_RESOLVER: &str = "nodejs-dist";
const GITHUB_DIRECT_LATEST_RESOLVER: &str = "github-direct-latest";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCatalogEntry {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub github_repo: Option<String>,
    #[serde(default)]
    pub asset_linux: Option<String>,
    #[serde(default)]
    pub asset_linux_arm64: Option<String>,
    #[serde(default)]
    pub asset_windows: Option<String>,
    #[serde(default)]
    pub checksum_linux: Option<String>,
    #[serde(default)]
    pub checksum_linux_arm64: Option<String>,
    #[serde(default)]
    pub checksum_windows: Option<String>,
    #[serde(default)]
    pub bin_linux: Option<String>,
    #[serde(default)]
    pub bin_linux_arm64: Option<String>,
    #[serde(default)]
    pub bin_windows: Option<String>,
    #[serde(default)]
    pub adapter: Option<String>,
    #[serde(default)]
    pub allowed_flags: Vec<String>,
    #[serde(default)]
    pub winget_id: Option<String>,
    #[serde(default)]
    pub scoop_pkg: Option<String>,
    #[serde(default)]
    pub brew_pkg: Option<String>,
    #[serde(default)]
    pub apt_pkg: Option<String>,
    /// Optional resolver override. `nodejs-dist` uses https://nodejs.org/dist;
    /// `github-direct-latest` downloads from https://github.com/<repo>/releases/latest/download/.
    #[serde(default)]
    pub resolver: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ToolsPolicy {
    #[serde(default)]
    pub allow_system_install: bool,
    #[serde(default)]
    pub allowed_system_packages: Vec<String>,
    #[serde(default)]
    pub allow_http: bool,
    #[serde(default)]
    pub github_api: Option<String>,
    #[serde(default)]
    pub nodejs_dist: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolOs {
    LinuxX86_64,
    LinuxArm64,
    WindowsX86_64,
}

impl ToolOs {
    pub fn host() -> Self {
        if cfg!(windows) {
            Self::WindowsX86_64
        } else if cfg!(target_arch = "aarch64") {
            Self::LinuxArm64
        } else {
            Self::LinuxX86_64
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::LinuxX86_64 => "linux-x86_64",
            Self::LinuxArm64 => "linux-arm64",
            Self::WindowsX86_64 => "windows-x86_64",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResolvedDownload {
    pub name: String,
    pub os: String,
    pub asset: String,
    pub url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub binary: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstalledTool {
    pub name: String,
    pub path: String,
    pub binary: String,
    #[serde(default)]
    pub sha256: Option<String>,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub adapter: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct InstallRequest {
    pub name: String,
    pub url: Option<String>,
    pub sha256: Option<String>,
    pub bin: Option<String>,
    pub system: bool,
    pub dry_run: bool,
    pub allow_http: bool,
    pub cli_system_flag: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstallPreview {
    pub ok: bool,
    pub name: String,
    pub dry_run: bool,
    pub system: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub binary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

pub fn validate_tool_name(name: &str) -> Result<()> {
    if name.is_empty() || name.len() > MAX_NAME_LEN {
        return Err(OsMiniError::Invalid(
            "tool name is empty or too long".into(),
        ));
    }
    if name.contains('\0')
        || name.contains('/')
        || name.contains('\\')
        || name.contains("..")
        || name.contains(':')
    {
        return Err(OsMiniError::Invalid(format!(
            "tool name '{name}' is not a safe slug"
        )));
    }
    if name.starts_with('-') || name.ends_with('-') || name.contains("--") {
        return Err(OsMiniError::Invalid(format!(
            "tool name '{name}' must be kebab-case"
        )));
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    {
        return Err(OsMiniError::Invalid(format!(
            "tool name '{name}' must be kebab-case"
        )));
    }
    Ok(())
}

pub fn builtin_catalog() -> Vec<ToolCatalogEntry> {
    vec![
        catalog_entry(
            "ffmpeg",
            "Record, convert, and stream audio and video.",
            Some("FFmpeg-Builds/FFmpeg-Builds"),
            Some("ffmpeg-master-latest-linux64-gpl.tar.xz"),
            Some("ffmpeg-master-latest-linuxarm64-gpl.tar.xz"),
            Some("ffmpeg-master-latest-win64-gpl.zip"),
            Some("checksums.sha256"),
            Some("checksums.sha256"),
            Some("checksums.sha256"),
            Some("bin/ffmpeg"),
            Some("bin/ffmpeg.exe"),
            None,
            &["-y", "-i", "-vf", "-vn", "-an"],
            Some("Gyan.FFmpeg"),
            Some("ffmpeg"),
            Some("ffmpeg"),
            Some("ffmpeg"),
        ),
        catalog_entry(
            "uv",
            "Fast Python package and project manager.",
            Some("astral-sh/uv"),
            Some("uv-x86_64-unknown-linux-gnu.tar.gz"),
            Some("uv-aarch64-unknown-linux-gnu.tar.gz"),
            Some("uv-x86_64-pc-windows-msvc.zip"),
            Some("uv-x86_64-unknown-linux-gnu.tar.gz.sha256"),
            Some("uv-aarch64-unknown-linux-gnu.tar.gz.sha256"),
            Some("uv-x86_64-pc-windows-msvc.zip.sha256"),
            Some("uv"),
            Some("uv.exe"),
            None,
            &["--help", "--version"],
            Some("astral-sh.uv"),
            Some("uv"),
            Some("uv"),
            None,
        ),
        catalog_entry(
            "ollama",
            "Run private AI models locally on this computer.",
            Some("ollama/ollama"),
            Some("ollama-linux-amd64.tar.zst"),
            Some("ollama-linux-arm64.tar.zst"),
            None,
            Some("sha256sum.txt"),
            Some("sha256sum.txt"),
            None,
            Some("bin/ollama"),
            Some("ollama.exe"),
            None,
            &["--version", "list"],
            Some("Ollama.Ollama"),
            None,
            Some("ollama"),
            None,
        ),
        catalog_entry(
            "node",
            "JavaScript runtime for local tools and scripts.",
            None,
            Some("node-v*-linux-x64.tar.gz"),
            Some("node-v*-linux-arm64.tar.gz"),
            Some("node-v*-win-x64.zip"),
            Some("SHASUMS256.txt"),
            Some("SHASUMS256.txt"),
            Some("SHASUMS256.txt"),
            Some("bin/node"),
            Some("node.exe"),
            None,
            &["--version"],
            Some("OpenJS.NodeJS"),
            Some("nodejs"),
            Some("node"),
            Some("nodejs"),
        ),
        catalog_entry(
            "jq",
            "Command-line JSON processor.",
            Some("jqlang/jq"),
            Some("jq-linux-amd64"),
            Some("jq-linux-arm64"),
            Some("jq-windows-amd64.exe"),
            Some("sha256sum.txt"),
            Some("sha256sum.txt"),
            Some("sha256sum.txt"),
            Some("jq"),
            Some("jq.exe"),
            None,
            &[],
            Some("jqlang.jq"),
            Some("jq"),
            Some("jq"),
            Some("jq"),
        ),
        catalog_entry(
            "ripgrep",
            "Fast recursive text search.",
            Some("BurntSushi/ripgrep"),
            Some("ripgrep-*-x86_64-unknown-linux-musl.tar.gz"),
            Some("ripgrep-*-aarch64-unknown-linux-musl.tar.gz"),
            Some("ripgrep-*-x86_64-pc-windows-msvc.zip"),
            None,
            Some("ripgrep-*-aarch64-unknown-linux-musl.tar.gz.sha256"),
            None,
            Some("rg"),
            Some("rg.exe"),
            None,
            &["-n", "-i", "--glob"],
            Some("BurntSushi.ripgrep.MSVC"),
            Some("ripgrep"),
            Some("ripgrep"),
            Some("ripgrep"),
        ),
        catalog_entry(
            "yt-dlp",
            "Download videos from supported sites.",
            Some("yt-dlp/yt-dlp"),
            Some("yt-dlp_linux"),
            Some("yt-dlp_linux_aarch64"),
            Some("yt-dlp.exe"),
            Some("SHA2-256SUMS"),
            Some("SHA2-256SUMS"),
            Some("SHA2-256SUMS"),
            Some("yt-dlp"),
            Some("yt-dlp.exe"),
            None,
            &["-o", "-f", "--no-playlist"],
            Some("yt-dlp.yt-dlp"),
            Some("yt-dlp"),
            Some("yt-dlp"),
            None,
        ),
        catalog_entry(
            "imagemagick",
            "Convert and edit images.",
            Some("ImageMagick/ImageMagick"),
            Some("ImageMagick-*-portable-Q16-HDRI-linux-x64.tar.xz"),
            Some("ImageMagick-*-portable-Q16-HDRI-linux-arm64.tar.xz"),
            Some("ImageMagick-*-portable-Q16-HDRI-x64.7z"),
            None,
            None,
            None,
            Some("bin/magick"),
            Some("magick.exe"),
            None,
            &["convert", "identify"],
            Some("ImageMagick.ImageMagick"),
            Some("imagemagick"),
            Some("imagemagick"),
            Some("imagemagick"),
        ),
        catalog_entry(
            "blender",
            "Portable Blender for headless renders.",
            None,
            Some("blender-5.3.1-linux-x64.tar.xz"),
            None,
            Some("blender-5.3.1-windows-x64.zip"),
            Some("32949925325bb85ee4273ea4c05841aa7abad81c5549c1543409f6824bc182fe"),
            None,
            Some("7545c1e6e505297e8ba63d2cd6939daeba6c90c91946a8f6b7ef741e334b8005"),
            Some("blender-5.3.1-linux-x64/blender"),
            Some("blender-5.3.1-windows-x64/blender.exe"),
            Some("blender"),
            &[],
            Some("BlenderFoundation.Blender"),
            Some("blender"),
            Some("blender"),
            Some("blender"),
        ),
    ]
}

#[allow(clippy::too_many_arguments)]
fn catalog_entry(
    name: &str,
    description: &str,
    github_repo: Option<&str>,
    asset_linux: Option<&str>,
    asset_linux_arm64: Option<&str>,
    asset_windows: Option<&str>,
    checksum_linux: Option<&str>,
    checksum_linux_arm64: Option<&str>,
    checksum_windows: Option<&str>,
    bin_linux: Option<&str>,
    bin_windows: Option<&str>,
    adapter: Option<&str>,
    allowed_flags: &[&str],
    winget_id: Option<&str>,
    scoop_pkg: Option<&str>,
    brew_pkg: Option<&str>,
    apt_pkg: Option<&str>,
) -> ToolCatalogEntry {
    ToolCatalogEntry {
        name: name.into(),
        description: description.into(),
        github_repo: github_repo.map(|s| s.to_string()),
        asset_linux: asset_linux.map(|s| s.to_string()),
        asset_linux_arm64: asset_linux_arm64.map(|s| s.to_string()),
        asset_windows: asset_windows.map(|s| s.to_string()),
        checksum_linux: checksum_linux.map(|s| s.to_string()),
        checksum_linux_arm64: checksum_linux_arm64.map(|s| s.to_string()),
        checksum_windows: checksum_windows.map(|s| s.to_string()),
        bin_linux: bin_linux.map(|s| s.to_string()),
        bin_linux_arm64: None,
        bin_windows: bin_windows.map(|s| s.to_string()),
        adapter: adapter.map(|s| s.to_string()),
        allowed_flags: allowed_flags.iter().map(|s| s.to_string()).collect(),
        winget_id: winget_id.map(|s| s.to_string()),
        scoop_pkg: scoop_pkg.map(|s| s.to_string()),
        brew_pkg: brew_pkg.map(|s| s.to_string()),
        apt_pkg: apt_pkg.map(|s| s.to_string()),
        resolver: if name == "node" {
            Some(NODEJS_RESOLVER.into())
        } else if name == "blender" {
            Some("blender-dist".into())
        } else if name == "ollama" {
            Some(GITHUB_DIRECT_LATEST_RESOLVER.into())
        } else {
            None
        },
    }
}

pub fn catalog_search_paths(home: &Path) -> Vec<PathBuf> {
    let mut paths = vec![home.join("tools-catalog.json")];
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let beside = dir.join("tools-catalog.json");
            if beside != home.join("tools-catalog.json") {
                paths.push(beside);
            }
        }
    }
    paths
}

pub fn load_catalog(home: &Path) -> Vec<ToolCatalogEntry> {
    let mut catalog = builtin_catalog();
    for path in catalog_search_paths(home) {
        if let Ok(bytes) = fs::read(&path) {
            if let Ok(extra) = parse_catalog_bytes(&bytes) {
                merge_catalog(&mut catalog, extra);
            }
        }
    }
    catalog
}

fn parse_catalog_bytes(bytes: &[u8]) -> Result<Vec<ToolCatalogEntry>> {
    let value: Value = serde_json::from_slice(bytes)?;
    if let Some(items) = value.as_array() {
        return Ok(serde_json::from_value(Value::Array(items.clone()))?);
    }
    if let Some(items) = value.get("tools") {
        return Ok(serde_json::from_value(items.clone())?);
    }
    Err(OsMiniError::Invalid(
        "tools-catalog.json must be an array or {\"tools\": [...]}".into(),
    ))
}

fn merge_catalog(catalog: &mut Vec<ToolCatalogEntry>, extra: Vec<ToolCatalogEntry>) {
    for entry in extra {
        if let Some(existing) = catalog.iter_mut().find(|item| item.name == entry.name) {
            *existing = entry;
        } else {
            catalog.push(entry);
        }
    }
}

pub fn load_policy(home: &Path) -> ToolsPolicy {
    let path = home.join("tools-policy.json");
    fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

pub fn save_policy(home: &Path, policy: &ToolsPolicy) -> Result<()> {
    fs::create_dir_all(home)?;
    fs::write(
        home.join("tools-policy.json"),
        serde_json::to_vec_pretty(policy)?,
    )?;
    Ok(())
}

pub fn catalog_status(home: &Path) -> Vec<Value> {
    catalog_status_with(home, false)
}

pub fn catalog_status_with(home: &Path, rescan: bool) -> Vec<Value> {
    let installed = list_installed(home);
    let detected = crate::tool_detect::detect_all(rescan);
    load_catalog(home)
        .into_iter()
        .map(|entry| {
            let portable = installed.iter().find(|tool| tool.name == entry.name);
            let is_installed = portable.is_some();
            let found = detected.iter().find(|d| d.name == entry.name && d.found);
            // A portable copy inside OSminiAI's own tools folder is reported as installed.
            let found = found.filter(|d| {
                let tools_root = home.join("tools");
                !d.path.as_deref().map(|p| Path::new(p).starts_with(&tools_root)).unwrap_or(false)
            });
            json!({
                "name": entry.name,
                "description": entry.description,
                "github_repo": entry.github_repo,
                "asset": current_asset(&entry),
                "adapter": entry.adapter,
                "winget_id": entry.winget_id,
                "scoop_pkg": entry.scoop_pkg,
                "brew_pkg": entry.brew_pkg,
                "apt_pkg": entry.apt_pkg,
                "installed": is_installed,
                "portable_path": portable.map(|t| t.binary.clone()),
                "portable_runnable": portable.map(|t| crate::tool_detect::adapter_can_run(&entry.name, Path::new(&t.binary))),
                "found_on_pc": found.is_some(),
                "found_path": found.and_then(|d| d.path.clone()),
                "found_version": found.and_then(|d| d.version.clone()),
                "found_source": found.and_then(|d| d.source.clone()),
                "found_runnable": found.map(|d| d.runnable).unwrap_or(false),
                "found_error": found.and_then(|d| d.launch_error.clone()),
                "os": current_os(),
            })
        })
        .collect()
}

/// Remember the copy of a catalog tool that is already on this computer, so
/// adapters and recipes use it. Does not download or install anything.
pub fn use_detected_tool(home: &Path, name: &str) -> Result<Value> {
    validate_tool_name(name)?;
    let catalog = load_catalog(home);
    let entry = catalog
        .iter()
        .find(|e| e.name == name)
        .ok_or_else(|| OsMiniError::NotFound(format!("catalog tool {name}")))?;
    let path = crate::tool_detect::detected_path(name)
        .ok_or_else(|| match crate::tool_detect::unavailable_for(name) {
            Some(message) => OsMiniError::Invalid(message),
            None => OsMiniError::NotFound(format!("{name} was not found on this PC")),
        })?;
    let adapter = entry.adapter.clone().unwrap_or_else(|| name.to_string());
    if adapter == "blender" || adapter == "browser" {
        crate::adapters::discover::set_adapter_override(home, &adapter, &path)?;
    } else {
        let mut cfg = load_adapter_config(home);
        cfg.overrides.insert(name.to_string(), path.display().to_string());
        cfg.custom.retain(|item| item.name != name);
        cfg.custom.push(CustomAdapterConfig {
            name: name.to_string(),
            binary: path.display().to_string(),
            candidates: vec![name.to_string()],
            allowed_flags: entry.allowed_flags.clone(),
            timeout_ms: Some(30_000),
        });
        save_adapter_config(home, &cfg)?;
    }
    Ok(json!({
        "ok": true,
        "name": name,
        "path": path.display().to_string(),
        "message": format!("Using {name} already on this PC: {}", path.display()),
    }))
}

pub fn list_installed(home: &Path) -> Vec<InstalledTool> {
    let root = home.join("tools");
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir(&root) else {
        return out;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let manifest = path.join(MANIFEST_NAME);
        if let Ok(bytes) = fs::read(&manifest) {
            if let Ok(tool) = serde_json::from_slice::<InstalledTool>(&bytes) {
                out.push(tool);
            }
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

fn current_os() -> &'static str {
    ToolOs::host().as_str()
}

fn asset_for_os(entry: &ToolCatalogEntry, os: ToolOs) -> Option<String> {
    match os {
        ToolOs::WindowsX86_64 => entry.asset_windows.clone(),
        ToolOs::LinuxArm64 => entry.asset_linux_arm64.clone(),
        ToolOs::LinuxX86_64 => entry.asset_linux.clone(),
    }
}

fn checksum_for_os(entry: &ToolCatalogEntry, os: ToolOs) -> Option<String> {
    match os {
        ToolOs::WindowsX86_64 => entry.checksum_windows.clone(),
        ToolOs::LinuxArm64 => entry.checksum_linux_arm64.clone(),
        ToolOs::LinuxX86_64 => entry.checksum_linux.clone(),
    }
}

fn bin_for_os(entry: &ToolCatalogEntry, os: ToolOs) -> Option<String> {
    match os {
        ToolOs::WindowsX86_64 => entry
            .bin_windows
            .clone()
            .or_else(|| entry.bin_linux.clone()),
        ToolOs::LinuxArm64 => entry
            .bin_linux_arm64
            .clone()
            .or_else(|| entry.bin_linux.clone()),
        ToolOs::LinuxX86_64 => entry.bin_linux.clone(),
    }
}

fn current_asset(entry: &ToolCatalogEntry) -> Option<String> {
    asset_for_os(entry, ToolOs::host())
}

pub fn match_release_asset(release: &Value, pattern: &str) -> Option<(String, String)> {
    let assets = release.get("assets")?.as_array()?;
    let glob = Glob::new(pattern).ok()?.compile_matcher();
    for asset in assets {
        let name = asset.get("name").and_then(|v| v.as_str())?;
        let url = asset.get("browser_download_url").and_then(|v| v.as_str())?;
        if glob.is_match(name) || name == pattern {
            return Some((name.to_string(), url.to_string()));
        }
    }
    None
}

fn normalize_checksum_filename(raw: &str) -> &str {
    let mut name = raw.trim().trim_start_matches('*');
    while let Some(rest) = name
        .strip_prefix("./")
        .or_else(|| name.strip_prefix(".\\"))
    {
        name = rest;
    }
    name
}

pub fn parse_checksum_text(text: &str, asset_name: &str) -> Option<String> {
    let target = normalize_checksum_filename(asset_name);
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if line.eq_ignore_ascii_case(asset_name) {
            continue;
        }
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() == 1 && is_sha256(parts[0]) && text.lines().count() <= 2 {
            return Some(parts[0].to_ascii_lowercase());
        }
        if parts.len() >= 2 && is_sha256(parts[0]) {
            let file = normalize_checksum_filename(parts[1]);
            if file == target || file.rsplit(['/', '\\']).next() == Some(target) {
                return Some(parts[0].to_ascii_lowercase());
            }
        }
        if parts.len() >= 2
            && is_sha256(parts[parts.len() - 1])
            && (parts[0].contains(target) || parts.get(1).is_some_and(|p| p.contains(target)))
        {
            return Some(parts[parts.len() - 1].to_ascii_lowercase());
        }
    }
    None
}

fn is_sha256(value: &str) -> bool {
    value.len() == 64 && value.chars().all(|c| c.is_ascii_hexdigit())
}

fn github_api_base(policy: &ToolsPolicy) -> String {
    policy
        .github_api
        .clone()
        .or_else(|| std::env::var("OSMINIAI_GITHUB_API").ok())
        .unwrap_or_else(|| "https://api.github.com".into())
        .trim_end_matches('/')
        .to_string()
}

fn github_web_base() -> String {
    std::env::var("OSMINIAI_GITHUB_WEB")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| "https://github.com".into())
        .trim_end_matches('/')
        .to_string()
}

fn nodejs_dist_base(policy: &ToolsPolicy) -> String {
    policy
        .nodejs_dist
        .clone()
        .or_else(|| std::env::var("OSMINIAI_NODEJS_DIST").ok())
        .unwrap_or_else(|| "https://nodejs.org/dist".into())
        .trim_end_matches('/')
        .to_string()
}

fn max_download_bytes_for(name: &str) -> u64 {
    if name == "ollama" {
        MAX_LARGE_DOWNLOAD_BYTES
    } else {
        MAX_DOWNLOAD_BYTES
    }
}

async fn fetch_bytes(url: &str, allow_http: bool) -> Result<Vec<u8>> {
    check_download_url(url, allow_http)?;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(DOWNLOAD_TIMEOUT_SECS))
        .user_agent("osminiai-tools")
        .build()?;
    let response = client.get(url).send().await?;
    if !response.status().is_success() {
        return Err(OsMiniError::Other(format!(
            "download failed with status {}",
            response.status()
        )));
    }
    let bytes = response.bytes().await?;
    if bytes.len() as u64 > MAX_DOWNLOAD_BYTES {
        return Err(OsMiniError::Limit(
            "download is larger than the tool install limit".into(),
        ));
    }
    Ok(bytes.to_vec())
}

async fn download_to_file(
    url: &str,
    dest: &Path,
    allow_http: bool,
    max_bytes: u64,
) -> Result<(u64, String)> {
    use tokio::io::AsyncWriteExt;

    check_download_url(url, allow_http)?;
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(30))
        .timeout(Duration::from_secs(STREAM_DOWNLOAD_TIMEOUT_SECS))
        .user_agent("osminiai-tools")
        .build()?;
    let mut response = client.get(url).send().await?;
    if !response.status().is_success() {
        return Err(OsMiniError::Other(format!(
            "download failed with status {}",
            response.status()
        )));
    }
    if let Some(content_len) = response.content_length() {
        if content_len > max_bytes {
            return Err(OsMiniError::Limit(
                "download is larger than the tool install limit".into(),
            ));
        }
    }
    let file = tokio::fs::File::create(dest).await?;
    let mut writer = tokio::io::BufWriter::with_capacity(256 * 1024, file);
    let mut hasher = Sha256::new();
    let mut total: u64 = 0;
    while let Some(chunk) = response.chunk().await? {
        total = total.saturating_add(chunk.len() as u64);
        if total > max_bytes {
            drop(writer);
            let _ = tokio::fs::remove_file(dest).await;
            return Err(OsMiniError::Limit(
                "download is larger than the tool install limit".into(),
            ));
        }
        hasher.update(&chunk);
        writer.write_all(&chunk).await?;
    }
    writer.flush().await?;
    let file = writer.into_inner();
    file.sync_all().await?;
    drop(file);
    Ok((total, hex::encode(hasher.finalize())))
}

fn check_download_url(url: &str, allow_http: bool) -> Result<()> {
    let lower = url.to_ascii_lowercase();
    if lower.starts_with("https://") {
        return Ok(());
    }
    if allow_http && lower.starts_with("http://") {
        return Ok(());
    }
    Err(OsMiniError::Policy(
        "tool downloads must use HTTPS unless --allow-http is set".into(),
    ))
}

fn uses_nodejs_dist(entry: &ToolCatalogEntry) -> bool {
    entry.resolver.as_deref() == Some(NODEJS_RESOLVER) || entry.name == "node"
}

fn uses_github_direct_latest(entry: &ToolCatalogEntry) -> bool {
    entry.resolver.as_deref() == Some(GITHUB_DIRECT_LATEST_RESOLVER) || entry.name == "ollama"
}

fn direct_latest_urls(
    base: &str,
    repo: &str,
    asset: &str,
    checksum: Option<&str>,
) -> (String, Option<String>) {
    let base = base.trim_end_matches('/');
    let archive_url = format!("{base}/{repo}/releases/latest/download/{asset}");
    let checksum_url = checksum
        .filter(|s| !s.is_empty())
        .map(|file| format!("{base}/{repo}/releases/latest/download/{file}"));
    (archive_url, checksum_url)
}

async fn resolve_github_direct_latest(
    entry: &ToolCatalogEntry,
    os: ToolOs,
    allow_http: bool,
) -> Result<(String, String, Option<String>)> {
    resolve_github_direct_latest_from(&github_web_base(), entry, os, allow_http).await
}

async fn resolve_github_direct_latest_from(
    base: &str,
    entry: &ToolCatalogEntry,
    os: ToolOs,
    allow_http: bool,
) -> Result<(String, String, Option<String>)> {
    let repo = entry.github_repo.as_deref().ok_or_else(|| {
        OsMiniError::Invalid(format!(
            "catalog tool '{}' has no GitHub repo or portable asset for this OS",
            entry.name
        ))
    })?;
    let asset_name = asset_for_os(entry, os).ok_or_else(|| {
        OsMiniError::Invalid(format!(
            "catalog tool '{}' does not have an official portable build for {}; use --system if policy allows",
            entry.name,
            os.as_str()
        ))
    })?;
    if asset_name.contains('*') || asset_name.contains('?') || asset_name.contains('[') {
        return Err(OsMiniError::Invalid(format!(
            "catalog tool '{}' uses {GITHUB_DIRECT_LATEST_RESOLVER} and requires an exact asset filename, got '{asset_name}'",
            entry.name
        )));
    }
    let checksum_file = checksum_for_os(entry, os);
    let (url, checksum_url) =
        direct_latest_urls(base, repo, &asset_name, checksum_file.as_deref());
    let mut sha = None;
    if let Some(checksum_url) = checksum_url {
        let checksum_bytes = fetch_bytes(
            &checksum_url,
            allow_http || checksum_url.starts_with("http://"),
        )
        .await?;
        let text = String::from_utf8_lossy(&checksum_bytes);
        sha = parse_checksum_text(&text, &asset_name);
        if sha.is_none() {
            return Err(OsMiniError::NotFound(format!(
                "{} did not list {asset_name}",
                checksum_file.as_deref().unwrap_or("checksum file")
            )));
        }
    }
    Ok((asset_name, url, sha))
}

pub fn pick_latest_node_lts(index: &Value) -> Result<String> {
    let items = index
        .as_array()
        .ok_or_else(|| OsMiniError::Invalid("Node.js dist index.json must be an array".into()))?;
    for item in items {
        let is_lts = match item.get("lts") {
            Some(Value::String(name)) => !name.is_empty(),
            Some(Value::Bool(true)) => true,
            _ => false,
        };
        if !is_lts {
            continue;
        }
        let files = item.get("files").and_then(|v| v.as_array());
        let has_linux = files
            .map(|list| list.iter().any(|file| file.as_str() == Some("linux-x64")))
            .unwrap_or(false);
        let has_win = files
            .map(|list| list.iter().any(|file| file.as_str() == Some("win-x64-zip")))
            .unwrap_or(false);
        if has_linux && has_win {
            if let Some(version) = item.get("version").and_then(|v| v.as_str()) {
                return Ok(version.to_string());
            }
        }
    }
    Err(OsMiniError::NotFound(
        "no Node.js LTS build with linux-x64 and win-x64 zip archives".into(),
    ))
}

pub fn node_archive_name(version: &str, os: ToolOs) -> String {
    match os {
        ToolOs::LinuxX86_64 => format!("node-{version}-linux-x64.tar.gz"),
        ToolOs::LinuxArm64 => format!("node-{version}-linux-arm64.tar.gz"),
        ToolOs::WindowsX86_64 => format!("node-{version}-win-x64.zip"),
    }
}

async fn resolve_nodejs_asset(
    policy: &ToolsPolicy,
    os: ToolOs,
    allow_http: bool,
) -> Result<(String, String, Option<String>)> {
    let base = nodejs_dist_base(policy);
    let index_url = format!("{base}/index.json");
    let index_bytes =
        fetch_bytes(&index_url, allow_http || index_url.starts_with("http://")).await?;
    let index: Value = serde_json::from_slice(&index_bytes)?;
    let version = pick_latest_node_lts(&index)?;
    let asset_name = node_archive_name(&version, os);
    let url = format!("{base}/{version}/{asset_name}");
    let checksum_url = format!("{base}/{version}/SHASUMS256.txt");
    let checksum_bytes = fetch_bytes(
        &checksum_url,
        allow_http || checksum_url.starts_with("http://"),
    )
    .await?;
    let text = String::from_utf8_lossy(&checksum_bytes);
    let sha = parse_checksum_text(&text, &asset_name);
    if sha.is_none() {
        return Err(OsMiniError::NotFound(format!(
            "SHASUMS256.txt did not list {asset_name}"
        )));
    }
    Ok((asset_name, url, sha))
}

fn match_release_asset_with_fallback(release: &Value, pattern: &str) -> Option<(String, String)> {
    if let Some(found) = match_release_asset(release, pattern) {
        return Some(found);
    }
    if let Some(suffix) = pattern.strip_prefix("ffmpeg-master-latest-") {
        let dated_pattern = format!("ffmpeg-N-*-{suffix}");
        return match_release_asset(release, &dated_pattern);
    }
    None
}

async fn resolve_github_asset(
    policy: &ToolsPolicy,
    entry: &ToolCatalogEntry,
    os: ToolOs,
    allow_http: bool,
) -> Result<(String, String, Option<String>)> {
    let repo = entry.github_repo.as_deref().ok_or_else(|| {
        OsMiniError::Invalid(format!(
            "catalog tool '{}' has no GitHub repo or portable asset for this OS",
            entry.name
        ))
    })?;
    let pattern = asset_for_os(entry, os).ok_or_else(|| {
        OsMiniError::Invalid(format!(
            "catalog tool '{}' does not have an official portable build for {}; use --system if policy allows",
            entry.name,
            os.as_str()
        ))
    })?;
    let api = format!("{}/repos/{repo}/releases/latest", github_api_base(policy));
    let bytes = fetch_bytes(&api, allow_http || api.starts_with("http://")).await?;
    let release: Value = serde_json::from_slice(&bytes)?;
    let (asset_name, url) = match_release_asset_with_fallback(&release, &pattern).ok_or_else(|| {
        OsMiniError::NotFound(format!(
            "no release asset matching '{pattern}' for {}",
            entry.name
        ))
    })?;
    let mut sha = None;
    if let Some(checksum_pattern) = checksum_for_os(entry, os) {
        if let Some((_, checksum_url)) = match_release_asset(&release, &checksum_pattern) {
            let checksum_bytes = fetch_bytes(&checksum_url, allow_http).await?;
            let text = String::from_utf8_lossy(&checksum_bytes);
            sha = parse_checksum_text(&text, &asset_name);
        }
    }
    Ok((asset_name, url, sha))
}

async fn resolve_catalog_asset(
    policy: &ToolsPolicy,
    entry: &ToolCatalogEntry,
    os: ToolOs,
    allow_http: bool,
) -> Result<(String, String, Option<String>)> {
    if entry.resolver.as_deref() == Some("blender-dist") {
        let asset = asset_for_os(entry, os).ok_or_else(|| {
            if os == ToolOs::LinuxArm64 {
                OsMiniError::Invalid(
                    "Blender does not publish an official Linux ARM64 portable build yet. On Linux ARM64, install Blender with your system package manager (--system, if policy allows) or run Blender renders on an x86_64 Linux or Windows computer.".into(),
                )
            } else {
                OsMiniError::Invalid(format!(
                    "Blender has no official portable build for {}",
                    os.as_str()
                ))
            }
        })?;
        let digest = checksum_for_os(entry, os)
            .filter(|s| is_sha256(s))
            .ok_or_else(|| OsMiniError::Invalid("missing Blender checksum".into()))?;
        let url = format!("https://download.blender.org/release/Blender5.3/{asset}");
        return Ok((asset, url, Some(digest)));
    }
    if uses_nodejs_dist(entry) {
        resolve_nodejs_asset(policy, os, allow_http).await
    } else if uses_github_direct_latest(entry) {
        resolve_github_direct_latest(entry, os, allow_http).await
    } else {
        resolve_github_asset(policy, entry, os, allow_http).await
    }
}

pub async fn resolve_portable_download(
    home: &Path,
    name: &str,
    os: ToolOs,
) -> Result<ResolvedDownload> {
    validate_tool_name(name)?;
    let policy = load_policy(home);
    let catalog = load_catalog(home);
    let entry = catalog
        .iter()
        .find(|item| item.name == name)
        .ok_or_else(|| {
            OsMiniError::Invalid(format!(
                "unknown tool '{name}'; pass --url for a custom portable install"
            ))
        })?;
    let allow_http = policy.allow_http;
    let (asset, url, sha256) = resolve_catalog_asset(&policy, entry, os, allow_http).await?;
    Ok(ResolvedDownload {
        name: name.to_string(),
        os: os.as_str().to_string(),
        asset,
        url,
        sha256,
        binary: bin_for_os(entry, os),
    })
}

pub async fn preview_or_install(home: &Path, req: InstallRequest) -> Result<InstallPreview> {
    validate_tool_name(&req.name)?;
    let policy = load_policy(home);
    let catalog = load_catalog(home);
    let entry = catalog.iter().find(|item| item.name == req.name).cloned();
    let allow_http = req.allow_http || policy.allow_http;

    if req.system {
        return preview_or_system_install(home, &req, &policy, entry.as_ref()).await;
    }

    let (url, sha256, bin_hint) = if let Some(url) = req.url.clone() {
        (url, req.sha256.clone(), req.bin.clone())
    } else {
        let entry = entry.as_ref().ok_or_else(|| {
            OsMiniError::Invalid(format!(
                "unknown tool '{}'; pass --url for a custom portable install",
                req.name
            ))
        })?;
        let (_asset, url, catalog_sha) =
            resolve_catalog_asset(&policy, entry, ToolOs::host(), allow_http).await?;
        (
            url,
            req.sha256.clone().or(catalog_sha),
            req.bin
                .clone()
                .or_else(|| bin_for_os(entry, ToolOs::host())),
        )
    };
    check_download_url(&url, allow_http)?;

    if req.dry_run {
        return Ok(InstallPreview {
            ok: true,
            name: req.name,
            dry_run: true,
            system: false,
            url: Some(url),
            sha256,
            command: None,
            binary: bin_hint,
            message: Some("Dry run only. Nothing was downloaded.".into()),
        });
    }

    let tools_root = home.join("tools");
    fs::create_dir_all(&tools_root)?;
    let staging = tools_root.join(format!(".staging-{}-{}", req.name, uuid::Uuid::new_v4()));
    fs::create_dir_all(&staging)?;
    let install_result: Result<InstalledTool> = async {
        let archive_name = archive_name_from_url(&url);
        let archive_path = staging.join(&archive_name);
        let max_bytes = max_download_bytes_for(&req.name);
        let (_downloaded_bytes, actual) =
            download_to_file(&url, &archive_path, allow_http, max_bytes).await?;
        if let Some(expected) = &sha256 {
            if actual != expected.to_ascii_lowercase() {
                return Err(OsMiniError::Policy(format!(
                    "SHA-256 mismatch for {}: expected {expected}, got {actual}",
                    req.name
                )));
            }
        }
        install_staged_archive(
            &tools_root,
            &staging,
            &archive_path,
            &req.name,
            &url,
            bin_hint.as_deref(),
            sha256.clone().or(Some(actual)),
        )
    }
    .await;
    let _ = fs::remove_dir_all(&staging);
    let installed = install_result?;
    register_adapter(home, &installed, entry.as_ref())?;
    Ok(InstallPreview {
        ok: true,
        name: installed.name,
        dry_run: false,
        system: false,
        url: Some(url),
        sha256: installed.sha256,
        command: None,
        binary: Some(installed.binary),
        message: Some("Installed portable tool and registered it in adapters.json.".into()),
    })
}

async fn preview_or_system_install(
    home: &Path,
    req: &InstallRequest,
    policy: &ToolsPolicy,
    entry: Option<&ToolCatalogEntry>,
) -> Result<InstallPreview> {
    let enabled = policy.allow_system_install || req.cli_system_flag;
    if !enabled {
        return Err(OsMiniError::Policy(
            "system installs are disabled; set allow_system_install or pass --system".into(),
        ));
    }
    if !package_allowed(&req.name, policy, entry) {
        return Err(OsMiniError::Policy(format!(
            "package '{}' is not on the system install allowlist",
            req.name
        )));
    }
    let command = system_install_command(&req.name, entry)?;
    if req.dry_run {
        return Ok(InstallPreview {
            ok: true,
            name: req.name.clone(),
            dry_run: true,
            system: true,
            url: None,
            sha256: None,
            command: Some(command),
            binary: None,
            message: Some("Dry run only. The package manager was not started.".into()),
        });
    }
    let status = std::process::Command::new(&command[0])
        .args(&command[1..])
        .status()?;
    if !status.success() {
        return Err(OsMiniError::Other(format!(
            "system install command failed: {}",
            command.join(" ")
        )));
    }
    let _ = home;
    Ok(InstallPreview {
        ok: true,
        name: req.name.clone(),
        dry_run: false,
        system: true,
        url: None,
        sha256: None,
        command: Some(command),
        binary: None,
        message: Some("System package manager finished.".into()),
    })
}

fn package_allowed(name: &str, policy: &ToolsPolicy, entry: Option<&ToolCatalogEntry>) -> bool {
    if policy
        .allowed_system_packages
        .iter()
        .any(|item| item == name)
    {
        return true;
    }
    entry.is_some_and(|item| {
        item.winget_id.is_some()
            || item.scoop_pkg.is_some()
            || item.brew_pkg.is_some()
            || item.apt_pkg.is_some()
    })
}

fn system_install_command(name: &str, entry: Option<&ToolCatalogEntry>) -> Result<Vec<String>> {
    #[cfg(windows)]
    {
        if command_exists("winget") {
            let id = entry
                .and_then(|e| e.winget_id.clone())
                .unwrap_or_else(|| name.to_string());
            return Ok(vec![
                "winget".into(),
                "install".into(),
                "--id".into(),
                id,
                "-e".into(),
            ]);
        }
        if command_exists("scoop") {
            let pkg = entry
                .and_then(|e| e.scoop_pkg.clone())
                .unwrap_or_else(|| name.to_string());
            return Ok(vec!["scoop".into(), "install".into(), pkg]);
        }
        Err(OsMiniError::NotFound(
            "winget or scoop was not found on this computer".into(),
        ))
    }
    #[cfg(not(windows))]
    {
        if command_exists("apt-get") {
            let pkg = entry
                .and_then(|e| e.apt_pkg.clone())
                .unwrap_or_else(|| name.to_string());
            return Ok(vec!["apt-get".into(), "install".into(), "-y".into(), pkg]);
        }
        if command_exists("brew") {
            let pkg = entry
                .and_then(|e| e.brew_pkg.clone())
                .unwrap_or_else(|| name.to_string());
            return Ok(vec!["brew".into(), "install".into(), pkg]);
        }
        Err(OsMiniError::NotFound(
            "apt-get or brew was not found on this computer".into(),
        ))
    }
}

fn command_exists(name: &str) -> bool {
    if let Ok(path) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path) {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return true;
            }
            #[cfg(windows)]
            {
                if dir.join(format!("{name}.exe")).is_file() {
                    return true;
                }
            }
        }
    }
    false
}

fn install_staged_archive(
    tools_root: &Path,
    staging: &Path,
    archive_path: &Path,
    name: &str,
    source: &str,
    bin_hint: Option<&str>,
    sha256: Option<String>,
) -> Result<InstalledTool> {
    let extract_dir = staging.join("root");
    fs::create_dir_all(&extract_dir)?;
    extract_archive(archive_path, &extract_dir, name)?;
    let binary = find_installed_binary(&extract_dir, name, bin_hint)?;
    make_executable(&binary)?;
    let dest = tools_root.join(name);
    if dest.exists() {
        fs::remove_dir_all(&dest)?;
    }
    fs::rename(&extract_dir, &dest)?;
    let relative = binary
        .strip_prefix(&extract_dir)
        .unwrap_or(binary.as_path())
        .to_path_buf();
    let final_binary = dest.join(relative);
    let tool = InstalledTool {
        name: name.to_string(),
        path: dest.display().to_string(),
        binary: final_binary.display().to_string(),
        sha256,
        source: source.to_string(),
        adapter: None,
    };
    fs::write(dest.join(MANIFEST_NAME), serde_json::to_vec_pretty(&tool)?)?;
    Ok(tool)
}

fn archive_name_from_url(url: &str) -> String {
    url.rsplit('/')
        .next()
        .unwrap_or("download.bin")
        .split('?')
        .next()
        .unwrap_or("download.bin")
        .to_string()
}

pub fn extract_archive(archive: &Path, dest: &Path, tool_name: &str) -> Result<()> {
    let name = archive
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if name.ends_with(".zip") {
        extract_zip(archive, dest)
    } else if name.ends_with(".tar.gz") || name.ends_with(".tgz") {
        extract_tar_gz(archive, dest)
    } else if name.ends_with(".tar.xz") || name.ends_with(".txz") {
        extract_tar_xz(archive, dest)
    } else if name.ends_with(".tar.zst") || name.ends_with(".tzst") {
        extract_tar_zst(archive, dest)
    } else if name.ends_with(".7z") {
        extract_7z(archive, dest)
    } else {
        let file_name = if cfg!(windows) {
            format!("{tool_name}.exe")
        } else {
            tool_name.to_string()
        };
        let target = safe_join(dest, &file_name)?;
        fs::copy(archive, target)?;
        Ok(())
    }
}

fn extract_zip(archive: &Path, dest: &Path) -> Result<()> {
    let file = File::open(archive)?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| OsMiniError::Invalid(e.to_string()))?;
    for i in 0..zip.len() {
        let mut entry = zip
            .by_index(i)
            .map_err(|e| OsMiniError::Invalid(e.to_string()))?;
        let name = entry.name().replace('\\', "/");
        if name.ends_with('/') {
            let dir = safe_join(dest, name.trim_end_matches('/'))?;
            fs::create_dir_all(dir)?;
            continue;
        }
        let out_path = safe_join(dest, &name)?;
        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut out = File::create(&out_path)?;
        std::io::copy(&mut entry, &mut out)?;
        #[cfg(unix)]
        if entry.unix_mode().unwrap_or(0) & 0o111 != 0 {
            make_executable(&out_path)?;
        }
    }
    Ok(())
}

fn extract_tar_gz(archive: &Path, dest: &Path) -> Result<()> {
    let file = File::open(archive)?;
    let decoder = flate2::read::GzDecoder::new(file);
    extract_tar_reader(decoder, dest)
}

fn extract_tar_xz(archive: &Path, dest: &Path) -> Result<()> {
    let file = File::open(archive)?;
    let mut reader = BufReader::new(file);
    let mut tar_bytes = Vec::new();
    lzma_rs::xz_decompress(&mut reader, &mut tar_bytes)
        .map_err(|e| OsMiniError::Invalid(format!("tar.xz decompress failed: {e}")))?;
    extract_tar_reader(Cursor::new(tar_bytes), dest)
}

fn extract_tar_zst(archive: &Path, dest: &Path) -> Result<()> {
    extract_tar_zst_with("zstd", archive, dest)
}

fn extract_tar_zst_with(program: &str, archive: &Path, dest: &Path) -> Result<()> {
    let mut cmd = std::process::Command::new(program);
    cmd.arg("-dc")
        .arg(archive)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let mut child = cmd.spawn().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            OsMiniError::NotFound(
                "zstd is required to extract .tar.zst archives; install zstd (for example: apt install zstd, dnf install zstd, or pacman -S zstd) and try again"
                    .into(),
            )
        } else {
            OsMiniError::Io(e)
        }
    })?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| OsMiniError::Other("failed to capture zstd stdout".into()))?;
    let extract_result = extract_tar_reader(stdout, dest);
    if extract_result.is_err() {
        let _ = child.kill();
    }
    let mut stderr_buf = String::new();
    if let Some(mut stderr) = child.stderr.take() {
        let _ = stderr.read_to_string(&mut stderr_buf);
    }
    let status = child.wait()?;
    extract_result?;
    if !status.success() {
        let detail = stderr_buf.trim();
        return Err(OsMiniError::Invalid(if detail.is_empty() {
            format!("zstd decompression failed with {status}")
        } else {
            format!("zstd decompression failed: {detail}")
        }));
    }
    Ok(())
}

fn safe_relative_symlink_target(dest: &Path, out_path: &Path, raw_target: &Path) -> Result<PathBuf> {
    if raw_target.is_absolute() {
        return Err(OsMiniError::Policy(format!(
            "archive symlink target escapes destination: {}",
            raw_target.display()
        )));
    }
    let parent = out_path.parent().unwrap_or(dest);
    let rel_parent = parent.strip_prefix(dest).unwrap_or_else(|_| Path::new(""));
    let mut depth: i32 = 0;
    for comp in rel_parent.components() {
        if matches!(comp, std::path::Component::Normal(_)) {
            depth += 1;
        }
    }
    for comp in raw_target.components() {
        match comp {
            std::path::Component::Normal(_) => depth += 1,
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                depth -= 1;
                if depth < 0 {
                    return Err(OsMiniError::Policy(format!(
                        "archive symlink target escapes destination: {}",
                        raw_target.display()
                    )));
                }
            }
            std::path::Component::RootDir | std::path::Component::Prefix(_) => {
                return Err(OsMiniError::Policy(format!(
                    "archive symlink target escapes destination: {}",
                    raw_target.display()
                )));
            }
        }
    }
    Ok(raw_target.to_path_buf())
}

fn extract_tar_reader<R: Read>(reader: R, dest: &Path) -> Result<()> {
    let mut tar = tar::Archive::new(reader);
    let mut pending_hardlinks: Vec<(PathBuf, PathBuf)> = Vec::new();
    for entry in tar.entries()? {
        let mut entry = entry?;
        let entry_type = entry.header().entry_type();
        let path = entry.path()?.to_string_lossy().replace('\\', "/");
        if entry_type.is_dir() || path.ends_with('/') {
            let trimmed = path.trim_end_matches('/');
            if !trimmed.is_empty() {
                fs::create_dir_all(safe_join(dest, trimmed)?)?;
            }
            continue;
        }
        let out_path = safe_join(dest, &path)?;
        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent)?;
        }
        if entry_type.is_symlink() {
            if let Some(link_name) = entry.link_name()? {
                let target = safe_relative_symlink_target(dest, &out_path, link_name.as_ref())?;
                let _ = fs::remove_file(&out_path);
                #[cfg(unix)]
                std::os::unix::fs::symlink(&target, &out_path)?;
                #[cfg(not(unix))]
                {
                    let resolved = out_path.parent().unwrap_or(dest).join(&target);
                    if resolved.is_file() {
                        fs::copy(&resolved, &out_path)?;
                    }
                }
            }
            continue;
        }
        if entry_type.is_hard_link() {
            if let Some(link_name) = entry.link_name()? {
                let link_str = link_name.to_string_lossy().replace('\\', "/");
                let target_path = safe_join(dest, &link_str)?;
                pending_hardlinks.push((target_path, out_path));
            }
            continue;
        }
        if !entry_type.is_file() {
            continue;
        }
        let mut out = File::create(&out_path)?;
        std::io::copy(&mut entry, &mut out)?;
        #[cfg(unix)]
        if entry.header().mode().unwrap_or(0) & 0o111 != 0 {
            make_executable(&out_path)?;
        }
    }
    for (target_path, out_path) in pending_hardlinks {
        if target_path.exists() {
            let _ = fs::remove_file(&out_path);
            if fs::hard_link(&target_path, &out_path).is_err() && target_path.is_file() {
                fs::copy(&target_path, &out_path)?;
            }
        }
    }
    Ok(())
}

fn extract_7z(archive: &Path, dest: &Path) -> Result<()> {
    let file = File::open(archive)?;
    sevenz_rust::decompress_with_extract_fn(file, dest, |entry, reader, _| {
        let name = entry.name().replace('\\', "/");
        if name.is_empty() {
            return Ok(true);
        }
        if entry.is_directory() || name.ends_with('/') {
            let dir = safe_join(dest, name.trim_end_matches('/'))
                .map_err(|e| sevenz_rust::Error::Other(e.to_string().into()))?;
            fs::create_dir_all(dir)?;
            return Ok(true);
        }
        let out_path =
            safe_join(dest, &name).map_err(|e| sevenz_rust::Error::Other(e.to_string().into()))?;
        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut out = File::create(&out_path)?;
        std::io::copy(reader, &mut out)?;
        Ok(true)
    })
    .map_err(|e| OsMiniError::Invalid(e.to_string()))?;
    Ok(())
}

pub fn safe_join(root: &Path, relative: &str) -> Result<PathBuf> {
    if relative.is_empty() || relative.contains('\0') {
        return Err(OsMiniError::Invalid(
            "archive path is empty or invalid".into(),
        ));
    }
    let rel = Path::new(relative);
    if rel.is_absolute() {
        return Err(OsMiniError::PathEscape(relative.into()));
    }
    let mut out = root.to_path_buf();
    for component in rel.components() {
        match component {
            Component::Normal(part) => out.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(OsMiniError::PathEscape(relative.into()));
            }
        }
    }
    if !out.starts_with(root) {
        return Err(OsMiniError::PathEscape(relative.into()));
    }
    Ok(out)
}

fn find_installed_binary(root: &Path, name: &str, hint: Option<&str>) -> Result<PathBuf> {
    if let Some(hint) = hint {
        let candidate = safe_join(root, hint)?;
        if candidate.is_file() {
            return Ok(candidate);
        }
        if let Some(found) = find_file_named(
            root,
            Path::new(hint)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(hint),
        ) {
            return Ok(found);
        }
    }
    let mut names = vec![name.to_string()];
    if cfg!(windows) {
        names.push(format!("{name}.exe"));
    }
    for candidate in names {
        if let Some(found) = find_file_named(root, &candidate) {
            return Ok(found);
        }
    }
    if hint.is_none() {
        let mut programs = walkdir::WalkDir::new(root)
            .into_iter()
            .filter_map(|entry| entry.ok())
            .filter(|entry| {
                if !entry.file_type().is_file() {
                    return false;
                }
                let file = entry.file_name().to_string_lossy().to_ascii_lowercase();
                if cfg!(windows) {
                    return file.ends_with(".exe");
                }
                !file.ends_with(".so")
                    && !file.contains(".so.")
                    && !file.ends_with(".dylib")
                    && crate::adapters::discover::is_executable(entry.path())
            });
        if let (Some(program), None) = (programs.next(), programs.next()) {
            return Ok(program.into_path());
        }
    }
    Err(OsMiniError::NotFound(format!(
        r#"could not find a binary for tool {name}; fill in the "binary path" field with the program's path inside the archive"#
    )))
}

fn find_file_named(root: &Path, name: &str) -> Option<PathBuf> {
    for entry in walkdir::WalkDir::new(root).into_iter().flatten() {
        if entry.file_type().is_file() && entry.file_name() == name {
            return Some(entry.path().to_path_buf());
        }
    }
    None
}

fn make_executable(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(path)?.permissions();
        perms.set_mode(perms.mode() | 0o755);
        fs::set_permissions(path, perms)?;
    }
    let _ = path;
    Ok(())
}

fn register_adapter(
    home: &Path,
    tool: &InstalledTool,
    entry: Option<&ToolCatalogEntry>,
) -> Result<()> {
    let mut cfg = load_adapter_config(home);
    let adapter = entry
        .and_then(|e| e.adapter.clone())
        .unwrap_or_else(|| tool.name.clone());
    if adapter == "blender" || adapter == "browser" {
        cfg.overrides.insert(adapter.clone(), tool.binary.clone());
    } else {
        cfg.custom.retain(|item| item.name != tool.name);
        cfg.custom.push(CustomAdapterConfig {
            name: tool.name.clone(),
            binary: tool.binary.clone(),
            candidates: vec![tool.name.clone()],
            allowed_flags: entry.map(|e| e.allowed_flags.clone()).unwrap_or_default(),
            timeout_ms: Some(30_000),
        });
    }
    save_adapter_config(home, &cfg)?;
    let mut updated = tool.clone();
    updated.adapter = Some(if adapter == "blender" || adapter == "browser" {
        adapter
    } else {
        tool.name.clone()
    });
    fs::write(
        PathBuf::from(&tool.path).join(MANIFEST_NAME),
        serde_json::to_vec_pretty(&updated)?,
    )?;
    Ok(())
}

pub fn remove_tool(home: &Path, name: &str) -> Result<InstalledTool> {
    validate_tool_name(name)?;
    let dir = home.join("tools").join(name);
    if dir.parent() != Some(home.join("tools").as_path()) {
        return Err(OsMiniError::Invalid(
            "tool path escaped tools directory".into(),
        ));
    }
    let manifest = dir.join(MANIFEST_NAME);
    let tool: InstalledTool = if manifest.is_file() {
        serde_json::from_slice(&fs::read(&manifest)?)?
    } else if dir.is_dir() {
        InstalledTool {
            name: name.to_string(),
            path: dir.display().to_string(),
            binary: String::new(),
            sha256: None,
            source: String::new(),
            adapter: None,
        }
    } else {
        return Err(OsMiniError::NotFound(format!("installed tool {name}")));
    };
    fs::remove_dir_all(&dir)?;
    unregister_adapter(home, name, &tool)?;
    Ok(tool)
}

fn unregister_adapter(home: &Path, name: &str, _tool: &InstalledTool) -> Result<()> {
    let mut cfg = load_adapter_config(home);
    let tools_prefix = home.join("tools").join(name);
    cfg.overrides.retain(|_, path| {
        let path = PathBuf::from(path.as_str());
        !path.starts_with(&tools_prefix)
    });
    cfg.custom.retain(|item| {
        item.name != name && !PathBuf::from(&item.binary).starts_with(&tools_prefix)
    });
    save_adapter_config(home, &cfg)?;
    Ok(())
}

impl Kernel {
    pub fn tools_catalog(&self) -> Vec<Value> {
        catalog_status(&self.config().home)
    }

    pub fn tools_list(&self) -> Vec<InstalledTool> {
        list_installed(&self.config().home)
    }

    pub fn tools_policy(&self) -> ToolsPolicy {
        load_policy(&self.config().home)
    }

    pub fn set_tools_policy(&self, policy: ToolsPolicy) -> Result<()> {
        save_policy(&self.config().home, &policy)
    }

    pub async fn tools_install(&self, req: InstallRequest) -> Result<InstallPreview> {
        if !req.dry_run {
            self.approvals().require(
                "install",
                &format!("Install {}", req.name),
                None,
                serde_json::json!({"name": req.name, "system": req.system}),
            )?;
        }
        let result = preview_or_install(&self.config().home, req).await?;
        if !result.dry_run {
            self.reload_adapters();
            self.record(
                "tool",
                None,
                format!("Installed tool '{}'", result.name),
                json!({"op": "install", "name": result.name, "system": result.system}),
            );
        }
        Ok(result)
    }

    pub fn tools_remove(&self, name: &str) -> Result<InstalledTool> {
        let tool = remove_tool(&self.config().home, name)?;
        self.reload_adapters();
        self.record(
            "tool",
            None,
            format!("Removed tool '{name}'"),
            json!({"op": "remove", "name": name}),
        );
        Ok(tool)
    }

    pub fn reload_adapters(&self) {
        let policy = self.adapter_policy_snapshot();
        let cfg = load_adapter_config(&self.config().home);
        self.set_adapter_config(cfg);
        self.set_adapter_policy(policy);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn ffmpeg_resolver_falls_back_to_dated_autobuild_asset() {
        let release = serde_json::json!({
            "tag_name": "autobuild-2026-12-30-12-43",
            "assets": [
                {
                    "name": "ffmpeg-N-131207-gda8c815cd5-linuxarm64-gpl-shared.tar.xz",
                    "browser_download_url": "https://example.test/shared.tar.xz"
                },
                {
                    "name": "ffmpeg-N-131207-gda8c815cd5-linuxarm64-gpl.tar.xz",
                    "browser_download_url": "https://example.test/static.tar.xz"
                }
            ]
        });
        let (name, url) = match_release_asset_with_fallback(
            &release,
            "ffmpeg-master-latest-linuxarm64-gpl.tar.xz",
        )
        .expect("dated autobuild fallback should match");
        assert_eq!(name, "ffmpeg-N-131207-gda8c815cd5-linuxarm64-gpl.tar.xz");
        assert_eq!(url, "https://example.test/static.tar.xz");
    }

    #[test]
    fn rejects_unsafe_tool_names() {
        assert!(validate_tool_name("ffmpeg").is_ok());
        assert!(validate_tool_name("../x").is_err());
        assert!(validate_tool_name("foo/bar").is_err());
        assert!(validate_tool_name("Foo").is_err());
    }

    #[test]
    fn matches_github_release_assets() {
        let release = json!({
            "assets": [
                {"name": "uv-x86_64-unknown-linux-gnu.tar.gz", "browser_download_url": "https://example.test/uv.tgz"},
                {"name": "uv-x86_64-pc-windows-msvc.zip", "browser_download_url": "https://example.test/uv.zip"}
            ]
        });
        let matched = match_release_asset(&release, "uv-x86_64-unknown-linux-gnu.tar.gz").unwrap();
        assert_eq!(matched.1, "https://example.test/uv.tgz");
        let globbed = match_release_asset(&release, "uv-*-linux-*.tar.gz");
        assert!(globbed.is_some());
    }

    #[test]
    fn custom_binary_must_be_unambiguous() {
        let root = tempfile::tempdir().unwrap();
        for file in ["app.exe", "helper.exe"] {
            let path = root.path().join(file);
            fs::write(&path, b"").unwrap();
            make_executable(&path).unwrap();
            let result = find_installed_binary(root.path(), "other", None);
            if file == "app.exe" {
                assert_eq!(result.unwrap(), path);
            } else {
                assert!(result.unwrap_err().to_string().contains("binary path"));
            }
        }
    }
    #[tokio::test]
    async fn blender_downloads_are_pinned() {
        let entry = builtin_catalog()
            .into_iter()
            .find(|e| e.name == "blender")
            .unwrap();
        for os in [ToolOs::LinuxX86_64, ToolOs::WindowsX86_64] {
            let (asset, url, sha) =
                resolve_catalog_asset(&ToolsPolicy::default(), &entry, os, false)
                    .await
                    .unwrap();
            assert_eq!(
                url,
                format!("https://download.blender.org/release/Blender5.3/{asset}")
            );
            assert!(is_sha256(&sha.unwrap()));
        }
    }
    #[test]
    fn parses_checksum_lines() {
        let text =
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa  uv-linux.tar.gz\n";
        assert_eq!(
            parse_checksum_text(text, "uv-linux.tar.gz").as_deref(),
            Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
        );
    }

    #[test]
    fn rejects_zip_slip_paths() {
        let root = Path::new("/tmp/tools-root");
        assert!(safe_join(root, "../escape").is_err());
        assert!(safe_join(root, "/abs").is_err());
        assert!(safe_join(root, "bin/tool").is_ok());
    }

    #[test]
    fn picks_latest_nodejs_lts_with_portable_archives() {
        let index = json!([
            {"version":"v27.0.0","lts":false,"files":["linux-x64","win-x64-zip"]},
            {"version":"v26.15.1","lts":"Lithium","files":["linux-x64","win-x64-zip"]},
            {"version":"v24.24.0","lts":"Krypton","files":["linux-x64","win-x64-zip"]}
        ]);
        assert_eq!(pick_latest_node_lts(&index).unwrap(), "v26.15.1");
        assert_eq!(
            node_archive_name("v26.15.1", ToolOs::LinuxX86_64),
            "node-v26.15.1-linux-x64.tar.gz"
        );
        assert_eq!(
            node_archive_name("v26.15.1", ToolOs::LinuxArm64),
            "node-v26.15.1-linux-arm64.tar.gz"
        );
        assert_eq!(
            node_archive_name("v26.15.1", ToolOs::WindowsX86_64),
            "node-v26.15.1-win-x64.zip"
        );
    }

    #[tokio::test]
    async fn blender_refuses_linux_arm64_with_plain_message() {
        let entry = builtin_catalog()
            .into_iter()
            .find(|e| e.name == "blender")
            .unwrap();
        assert!(asset_for_os(&entry, ToolOs::LinuxArm64).is_none());
        let err = resolve_catalog_asset(&ToolsPolicy::default(), &entry, ToolOs::LinuxArm64, false)
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("Linux ARM64"), "unexpected error: {err}");
        assert!(err.contains("--system"), "unexpected error: {err}");
    }

    #[test]
    fn builtin_catalog_patterns_cover_linux_arm64_and_refuse_blender() {
        let catalog = builtin_catalog();
        for name in [
            "ffmpeg",
            "uv",
            "node",
            "ollama",
            "jq",
            "ripgrep",
            "yt-dlp",
            "imagemagick",
        ] {
            let entry = catalog.iter().find(|item| item.name == name).unwrap();
            let asset = asset_for_os(entry, ToolOs::LinuxArm64)
                .unwrap_or_else(|| panic!("{name} missing linux-arm64 asset"));
            assert!(
                asset.contains("arm64") || asset.contains("aarch64"),
                "{name} linux-arm64 asset should target arm64/aarch64, got {asset}"
            );
        }
        let blender = catalog.iter().find(|item| item.name == "blender").unwrap();
        assert!(asset_for_os(blender, ToolOs::LinuxArm64).is_none());
    }

    #[test]
    fn builtin_catalog_patterns_cover_linux_and_windows() {
        let catalog = builtin_catalog();
        for name in ["ffmpeg", "node", "jq", "yt-dlp"] {
            let entry = catalog.iter().find(|item| item.name == name).unwrap();
            assert!(
                asset_for_os(entry, ToolOs::LinuxX86_64).is_some(),
                "{name} linux"
            );
            assert!(
                asset_for_os(entry, ToolOs::WindowsX86_64).is_some(),
                "{name} windows"
            );
        }
        let ffmpeg = catalog.iter().find(|item| item.name == "ffmpeg").unwrap();
        assert_eq!(
            ffmpeg.asset_linux.as_deref(),
            Some("ffmpeg-master-latest-linux64-gpl.tar.xz")
        );
        assert_eq!(
            ffmpeg.asset_windows.as_deref(),
            Some("ffmpeg-master-latest-win64-gpl.zip")
        );
        let node = catalog.iter().find(|item| item.name == "node").unwrap();
        assert_eq!(node.resolver.as_deref(), Some(NODEJS_RESOLVER));
        let ollama = catalog.iter().find(|item| item.name == "ollama").unwrap();
        assert_eq!(ollama.github_repo.as_deref(), Some("ollama/ollama"));
        assert_eq!(
            ollama.resolver.as_deref(),
            Some(GITHUB_DIRECT_LATEST_RESOLVER)
        );
        assert_eq!(
            asset_for_os(ollama, ToolOs::LinuxX86_64).as_deref(),
            Some("ollama-linux-amd64.tar.zst")
        );
        assert_eq!(
            asset_for_os(ollama, ToolOs::LinuxArm64).as_deref(),
            Some("ollama-linux-arm64.tar.zst")
        );
        assert_eq!(
            checksum_for_os(ollama, ToolOs::LinuxX86_64).as_deref(),
            Some("sha256sum.txt")
        );
        assert_eq!(
            checksum_for_os(ollama, ToolOs::LinuxArm64).as_deref(),
            Some("sha256sum.txt")
        );
        assert_eq!(
            bin_for_os(ollama, ToolOs::LinuxX86_64).as_deref(),
            Some("bin/ollama")
        );
        assert_eq!(
            bin_for_os(ollama, ToolOs::LinuxArm64).as_deref(),
            Some("bin/ollama")
        );
    }

    #[test]
    fn extract_tar_zst_reports_missing_zstd_clearly() {
        let dir = tempfile::tempdir().unwrap();
        let archive = dir.path().join("ollama-linux-amd64.tar.zst");
        fs::write(&archive, b"not-a-real-archive").unwrap();
        let dest = dir.path().join("out");
        fs::create_dir_all(&dest).unwrap();
        let err = extract_tar_zst_with("osminiai-nonexistent-zstd-binary", &archive, &dest)
            .unwrap_err()
            .to_string();
        assert!(
            err.to_lowercase().contains("install zstd"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn extract_tar_zst_unpacks_archive_when_zstd_available() {
        if !command_exists("zstd") {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let tar_path = dir.path().join("sample.tar");
        let zst_path = dir.path().join("sample.tar.zst");
        {
            let file = File::create(&tar_path).unwrap();
            let mut builder = tar::Builder::new(file);
            let payload = b"#!/bin/sh\necho ollama\n";
            let mut header = tar::Header::new_gnu();
            header.set_size(payload.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            builder
                .append_data(&mut header, "bin/ollama", &payload[..])
                .unwrap();
            builder.finish().unwrap();
        }
        let status = std::process::Command::new("zstd")
            .args(["-q", "-f"])
            .arg(&tar_path)
            .arg("-o")
            .arg(&zst_path)
            .status()
            .unwrap();
        assert!(status.success());

        let dest = dir.path().join("out");
        fs::create_dir_all(&dest).unwrap();
        extract_archive(&zst_path, &dest, "ollama").unwrap();
        let extracted = dest.join("bin/ollama");
        assert!(extracted.is_file());
        assert_eq!(fs::read(&extracted).unwrap(), b"#!/bin/sh\necho ollama\n");
    }

    async fn spawn_mock_http(
        routes: Vec<(String, Vec<u8>, bool)>,
    ) -> (String, tokio::task::JoinHandle<()>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let routes = routes.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let n = stream.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let path = req
                        .lines()
                        .next()
                        .and_then(|line| line.split_whitespace().nth(1))
                        .unwrap_or("");
                    if let Some((_, body, send_content_length)) =
                        routes.iter().find(|(p, _, _)| p == path)
                    {
                        let header = if *send_content_length {
                            format!(
                                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                body.len()
                            )
                        } else {
                            "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n".to_string()
                        };
                        let _ = stream.write_all(header.as_bytes()).await;
                        let _ = stream.write_all(body).await;
                    } else {
                        let _ = stream
                            .write_all(
                                b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                            )
                            .await;
                    }
                    let _ = stream.shutdown().await;
                });
            }
        });
        (format!("http://{addr}"), handle)
    }

    #[test]
    fn parses_dot_slash_checksum_filenames() {
        let amd64 = "af4d3fd0123456789abcdef0123456789abcdef0123456789abcdef012345678";
        let rocm = "1111111111111111111111111111111111111111111111111111111111111111";
        let arm64 = "2222222222222222222222222222222222222222222222222222222222222222";
        let text = format!(
            "{rocm}  ./ollama-linux-amd64-rocm.tar.zst\n\
             {amd64}  ./ollama-linux-amd64.tar.zst\n\
             {arm64}  *./ollama-linux-arm64.tar.zst\n"
        );
        assert_eq!(
            parse_checksum_text(&text, "ollama-linux-amd64.tar.zst").as_deref(),
            Some(amd64)
        );
        assert_eq!(
            parse_checksum_text(&text, "ollama-linux-arm64.tar.zst").as_deref(),
            Some(arm64)
        );
        assert_eq!(
            parse_checksum_text(&text, "ollama-darwin.tgz"),
            None
        );
    }

    #[tokio::test]
    async fn github_direct_latest_resolves_without_api() {
        let ollama = builtin_catalog()
            .into_iter()
            .find(|e| e.name == "ollama")
            .unwrap();
        assert!(uses_github_direct_latest(&ollama));
        let (archive_url, checksum_url) = direct_latest_urls(
            "https://github.com",
            "ollama/ollama",
            "ollama-linux-amd64.tar.zst",
            Some("sha256sum.txt"),
        );
        assert_eq!(
            archive_url,
            "https://github.com/ollama/ollama/releases/latest/download/ollama-linux-amd64.tar.zst"
        );
        assert_eq!(
            checksum_url.as_deref(),
            Some("https://github.com/ollama/ollama/releases/latest/download/sha256sum.txt")
        );

        let amd64_sha = "af4d3fd0123456789abcdef0123456789abcdef0123456789abcdef012345678";
        let arm64_sha = "bcde0123456789abcdef0123456789abcdef0123456789abcdef0123456789ab";
        let sha_body = format!(
            "{amd64_sha}  ./ollama-linux-amd64.tar.zst\n\
             {arm64_sha}  ./ollama-linux-arm64.tar.zst\n"
        );
        let (base, server) = spawn_mock_http(vec![(
            "/ollama/ollama/releases/latest/download/sha256sum.txt".into(),
            sha_body.into_bytes(),
            true,
        )])
        .await;

        let (asset, url, sha) =
            resolve_github_direct_latest_from(&base, &ollama, ToolOs::LinuxX86_64, true)
                .await
                .unwrap();
        assert_eq!(asset, "ollama-linux-amd64.tar.zst");
        assert_eq!(
            url,
            format!("{base}/ollama/ollama/releases/latest/download/ollama-linux-amd64.tar.zst")
        );
        assert_eq!(sha.as_deref(), Some(amd64_sha));

        let (asset_arm, url_arm, sha_arm) =
            resolve_github_direct_latest_from(&base, &ollama, ToolOs::LinuxArm64, true)
                .await
                .unwrap();
        assert_eq!(asset_arm, "ollama-linux-arm64.tar.zst");
        assert_eq!(
            url_arm,
            format!("{base}/ollama/ollama/releases/latest/download/ollama-linux-arm64.tar.zst")
        );
        assert_eq!(sha_arm.as_deref(), Some(arm64_sha));

        server.abort();
    }

    #[tokio::test]
    async fn download_to_file_streams_hash_and_enforces_limit() {
        assert_eq!(max_download_bytes_for("ollama"), 3 * 1024 * 1024 * 1024);
        assert_eq!(max_download_bytes_for("jq"), MAX_DOWNLOAD_BYTES);

        let payload = b"streamed-tool-archive-bytes-0123456789".to_vec();
        let expected_sha = hex::encode(Sha256::digest(&payload));
        let (base, server) = spawn_mock_http(vec![
            ("/archive.bin".into(), payload.clone(), true),
            ("/stream.bin".into(), payload.clone(), false),
        ])
        .await;

        let dir = tempfile::tempdir().unwrap();
        let ok_path = dir.path().join("archive.bin");
        let (written, sha) = download_to_file(
            &format!("{base}/archive.bin"),
            &ok_path,
            true,
            MAX_DOWNLOAD_BYTES,
        )
        .await
        .unwrap();
        assert_eq!(written, payload.len() as u64);
        assert_eq!(sha, expected_sha);
        assert_eq!(fs::read(&ok_path).unwrap(), payload);

        // Content-Length limit rejection.
        let limited_cl = dir.path().join("limited-cl.bin");
        let err = download_to_file(&format!("{base}/archive.bin"), &limited_cl, true, 8)
            .await
            .unwrap_err();
        assert!(matches!(err, OsMiniError::Limit(_)));
        assert!(!limited_cl.exists());

        // Streamed (no Content-Length) limit rejection removes partial file.
        let limited_stream = dir.path().join("limited-stream.bin");
        let err = download_to_file(&format!("{base}/stream.bin"), &limited_stream, true, 8)
            .await
            .unwrap_err();
        assert!(matches!(err, OsMiniError::Limit(_)));
        assert!(!limited_stream.exists());

        server.abort();
    }
}
