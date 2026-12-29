use crate::companion::CompanionHub;
use crate::error::{OsMiniError, Result};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

const RELEASES_PAGE: &str = "https://github.com/jblack541-sketch/osminiai/releases/latest";
const GITHUB_API_LATEST: &str =
    "https://api.github.com/repos/jblack541-sketch/osminiai/releases/latest";
const CHECK_TIMEOUT_SECS: u64 = 4;
const CHECK_CONNECT_TIMEOUT_SECS: u64 = 2;
const DOWNLOAD_TIMEOUT_SECS: u64 = 120;
const MAX_ARCHIVE_BYTES: u64 = 512 * 1024 * 1024;
const STARTUP_CHECK_DELAY_MS: u64 = 2500;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdatePrefs {
    #[serde(default = "default_true")]
    pub auto_update: bool,
}

fn default_true() -> bool {
    true
}

impl Default for UpdatePrefs {
    fn default() -> Self {
        Self { auto_update: true }
    }
}

impl UpdatePrefs {
    pub fn load(home: &Path) -> Self {
        let path = prefs_path(home);
        fs::read_to_string(path)
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, home: &Path) {
        let path = prefs_path(home);
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(raw) = serde_json::to_string_pretty(self) {
            let _ = fs::write(path, raw + "\n");
        }
    }
}

fn prefs_path(home: &Path) -> PathBuf {
    home.join("update.json")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdatePhase {
    Idle,
    Checking,
    UpToDate,
    Available,
    Downloading,
    Verifying,
    Installing,
    Restarting,
    Failed,
}

impl UpdatePhase {
    fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Checking => "checking",
            Self::UpToDate => "up_to_date",
            Self::Available => "available",
            Self::Downloading => "downloading",
            Self::Verifying => "verifying",
            Self::Installing => "installing",
            Self::Restarting => "restarting",
            Self::Failed => "failed",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateStatus {
    pub phase: UpdatePhase,
    pub current_version: String,
    pub latest_version: Option<String>,
    pub update_available: bool,
    pub auto_update: bool,
    pub message: String,
    pub download_url: Option<String>,
    pub error: Option<String>,
}

impl UpdateStatus {
    fn idle(auto_update: bool) -> Self {
        Self {
            phase: UpdatePhase::Idle,
            current_version: current_version().to_string(),
            latest_version: None,
            update_available: false,
            auto_update,
            message: format!("OSminiAI v{}", current_version()),
            download_url: Some(RELEASES_PAGE.into()),
            error: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ReleaseInfo {
    pub version: String,
    pub tag: String,
    pub asset_name: String,
    pub asset_url: String,
    pub checksums_url: String,
    pub newer: bool,
}

#[derive(Clone)]
pub struct UpdateHub {
    inner: Arc<UpdateInner>,
}

struct UpdateInner {
    home: PathBuf,
    companion: Mutex<Option<CompanionHub>>,
    prefs: Mutex<UpdatePrefs>,
    status: Mutex<UpdateStatus>,
    busy: AtomicBool,
    relaunch_ui: AtomicBool,
    relaunch_requested: AtomicBool,
    original_args: Vec<OsString>,
    runtime: Mutex<Option<tokio::runtime::Handle>>,
}

impl UpdateHub {
    pub fn new(home: PathBuf, relaunch_ui: bool) -> Self {
        let prefs = UpdatePrefs::load(&home);
        let status = UpdateStatus::idle(prefs.auto_update);
        Self {
            inner: Arc::new(UpdateInner {
                home,
                companion: Mutex::new(None),
                prefs: Mutex::new(prefs),
                status: Mutex::new(status),
                busy: AtomicBool::new(false),
                relaunch_ui: AtomicBool::new(relaunch_ui),
                relaunch_requested: AtomicBool::new(false),
                original_args: std::env::args_os().skip(1).collect(),
                runtime: Mutex::new(None),
            }),
        }
    }

    pub fn attach_companion(&self, companion: CompanionHub) {
        *self.inner.companion.lock() = Some(companion);
    }

    pub fn set_runtime(&self, handle: tokio::runtime::Handle) {
        *self.inner.runtime.lock() = Some(handle);
    }

    pub fn auto_update(&self) -> bool {
        self.inner.prefs.lock().auto_update
    }

    pub fn set_auto_update(&self, enabled: bool) {
        {
            let mut prefs = self.inner.prefs.lock();
            prefs.auto_update = enabled;
            prefs.save(&self.inner.home);
        }
        let mut status = self.inner.status.lock();
        status.auto_update = enabled;
        drop(status);
        self.publish_status();
    }

    pub fn snapshot(&self) -> UpdateStatus {
        self.inner.status.lock().clone()
    }

    pub fn api_value(&self) -> Value {
        let status = self.snapshot();
        json!({
            "ok": true,
            "phase": status.phase.as_str(),
            "current_version": status.current_version,
            "latest_version": status.latest_version,
            "update_available": status.update_available,
            "auto_update": status.auto_update,
            "message": status.message,
            "download_url": status.download_url,
            "error": status.error,
            "releases_page": RELEASES_PAGE,
        })
    }

    pub fn should_relaunch(&self) -> bool {
        self.inner.relaunch_requested.load(Ordering::SeqCst)
    }

    pub fn original_args(&self) -> &[OsString] {
        &self.inner.original_args
    }

    pub fn spawn_startup_check(&self) {
        if env_disables_update() {
            return;
        }
        let hub = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(STARTUP_CHECK_DELAY_MS)).await;
            if let Some(companion) = hub.companion() {
                if companion.shutdown_requested() {
                    return;
                }
            }
            let _ = hub.check_and_maybe_install(true).await;
        });
    }

    pub fn request_check_from_ui(&self) {
        let hub = self.clone();
        self.spawn_on_runtime(async move {
            let _ = hub.check_and_maybe_install(false).await;
        });
    }

    pub fn request_install_from_ui(&self) {
        let hub = self.clone();
        self.spawn_on_runtime(async move {
            let _ = hub.install_latest().await;
        });
    }

    fn spawn_on_runtime<F>(&self, fut: F)
    where
        F: std::future::Future<Output = ()> + Send + 'static,
    {
        if let Some(handle) = self.inner.runtime.lock().clone() {
            handle.spawn(fut);
        } else if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(fut);
        }
    }

    pub async fn check_and_maybe_install(&self, from_startup: bool) -> Result<UpdateStatus> {
        let status = self.check_now().await?;
        if status.update_available && self.auto_update() {
            return self.install_latest().await;
        }
        if from_startup && !status.update_available && status.phase != UpdatePhase::Failed {
            self.set_phase(
                UpdatePhase::Idle,
                format!("OSminiAI v{}", current_version()),
                None,
            );
        }
        Ok(self.snapshot())
    }

    pub async fn check_now(&self) -> Result<UpdateStatus> {
        if !self.begin_work() {
            return Ok(self.snapshot());
        }
        self.set_phase(
            UpdatePhase::Checking,
            "Checking for updates...".into(),
            None,
        );
        let result = fetch_latest_release(&latest_release_url()).await;
        self.end_work();
        match result {
            Ok(info) => {
                if info.newer {
                    self.apply_release(&info, UpdatePhase::Available);
                    self.set_message(format!("Update v{} available!", info.version));
                } else {
                    {
                        let mut status = self.inner.status.lock();
                        status.phase = UpdatePhase::UpToDate;
                        status.latest_version = Some(info.version.clone());
                        status.update_available = false;
                        status.message = format!("OSminiAI v{} is up to date.", current_version());
                        status.error = None;
                    }
                    self.publish_status();
                }
                Ok(self.snapshot())
            }
            Err(err) => {
                let message = format!("Could not check for updates: {err}");
                self.set_phase(UpdatePhase::Failed, message.clone(), Some(message.clone()));
                Err(OsMiniError::Other(message))
            }
        }
    }

    pub async fn install_latest(&self) -> Result<UpdateStatus> {
        if !self.begin_work() {
            return Ok(self.snapshot());
        }
        let outcome = self.install_latest_inner().await;
        self.end_work();
        match outcome {
            Ok(status) => Ok(status),
            Err(err) => {
                let message = err.to_string();
                self.set_phase(UpdatePhase::Failed, message.clone(), Some(message));
                Err(err)
            }
        }
    }

    async fn install_latest_inner(&self) -> Result<UpdateStatus> {
        self.set_phase(
            UpdatePhase::Checking,
            "Checking for updates...".into(),
            None,
        );
        let info = fetch_latest_release(&latest_release_url()).await?;
        self.apply_release(&info, UpdatePhase::Available);
        if !info.newer {
            self.set_phase(
                UpdatePhase::UpToDate,
                format!(
                    "OSminiAI v{} is already the latest version.",
                    current_version()
                ),
                None,
            );
            return Ok(self.snapshot());
        }

        self.set_phase(
            UpdatePhase::Downloading,
            format!("Updating to v{}...", info.version),
            None,
        );
        let target = target_executable()?;
        let work = work_dir(&target)?;
        let downloaded = download_verified_archive(&info, &work, |phase, message| {
            self.set_phase(phase, message, None);
        })
        .await?;

        self.set_phase(
            UpdatePhase::Installing,
            format!("Installing OSminiAI v{}...", info.version),
            None,
        );
        let extract_dir = work.join("extract");
        let _ = fs::remove_dir_all(&extract_dir);
        fs::create_dir_all(&extract_dir)?;
        let new_binary = extract_osminiai_binary(&downloaded.archive_path, &extract_dir)?;
        let relaunch = self.inner.relaunch_ui.load(Ordering::SeqCst);
        #[cfg(windows)]
        let deferred = windows::bundle(&new_binary, &target, relaunch)?;
        #[cfg(not(windows))]
        let deferred = {
            replace_binary(&target, &fs::read(&new_binary)?)?;
            false
        };
        // Deferred files are staged beside their installed targets, outside work.
        let _ = fs::remove_dir_all(&work);

        if deferred {
            self.set_phase(
                UpdatePhase::Restarting,
                "File in use. The update helper will retry after this process exits.".into(),
                None,
            );
            if let Some(companion) = self.companion() {
                companion.request_shutdown();
            }
        } else if relaunch {
            self.set_phase(
                UpdatePhase::Restarting,
                format!("Restarting OSminiAI v{}...", info.version),
                None,
            );
            self.inner.relaunch_requested.store(true, Ordering::SeqCst);
            if let Some(companion) = self.companion() {
                companion.request_shutdown();
            }
        } else {
            self.set_phase(
                UpdatePhase::UpToDate,
                format!(
                    "OSminiAI v{} is installed. Start OSminiAI again to use the new version.",
                    info.version
                ),
                None,
            );
            let mut status = self.inner.status.lock();
            status.current_version = info.version.clone();
            status.latest_version = Some(info.version);
            status.update_available = false;
        }
        Ok(self.snapshot())
    }

    fn apply_release(&self, info: &ReleaseInfo, phase: UpdatePhase) {
        let mut status = self.inner.status.lock();
        status.phase = phase;
        status.latest_version = Some(info.version.clone());
        status.update_available = info.newer;
        status.download_url = Some(RELEASES_PAGE.into());
        status.error = None;
        drop(status);
        self.publish_status();
    }

    fn set_phase(&self, phase: UpdatePhase, message: String, error: Option<String>) {
        {
            let mut status = self.inner.status.lock();
            status.phase = phase;
            status.message = message;
            status.error = error;
            if matches!(
                phase,
                UpdatePhase::Downloading
                    | UpdatePhase::Verifying
                    | UpdatePhase::Installing
                    | UpdatePhase::Restarting
                    | UpdatePhase::Available
            ) {
                status.update_available = true;
            }
        }
        self.publish_status();
    }

    fn set_message(&self, message: String) {
        self.inner.status.lock().message = message;
        self.publish_status();
    }

    fn publish_status(&self) {
        let status = self.snapshot();
        if let Some(companion) = self.companion() {
            companion.set_update_message(companion_bubble(&status));
        }
    }

    fn companion(&self) -> Option<CompanionHub> {
        self.inner.companion.lock().clone()
    }

    fn begin_work(&self) -> bool {
        self.inner
            .busy
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
    }

    fn end_work(&self) {
        self.inner.busy.store(false, Ordering::SeqCst);
    }
}

fn companion_bubble(status: &UpdateStatus) -> Option<String> {
    match status.phase {
        UpdatePhase::Checking => Some("Checking for updates...".into()),
        UpdatePhase::Downloading | UpdatePhase::Verifying | UpdatePhase::Installing => {
            let version = status
                .latest_version
                .clone()
                .unwrap_or_else(|| current_version().to_string());
            Some(format!("Updating to v{version}..."))
        }
        UpdatePhase::Restarting => Some("Restarting OSminiAI...".into()),
        UpdatePhase::Available => {
            let version = status
                .latest_version
                .clone()
                .unwrap_or_else(|| "new".into());
            Some(format!("Update v{version} available!"))
        }
        _ => None,
    }
}

pub fn current_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

pub fn env_disables_update() -> bool {
    matches!(
        std::env::var("OSMINIAI_NO_UPDATE").ok().as_deref(),
        Some("1") | Some("true") | Some("TRUE") | Some("yes") | Some("YES")
    )
}

pub fn latest_release_url() -> String {
    if let Ok(base) = std::env::var("OSMINIAI_UPDATE_API") {
        let base = base.trim().trim_end_matches('/');
        if !base.is_empty() {
            return format!("{base}/repos/jblack541-sketch/osminiai/releases/latest");
        }
    }
    GITHUB_API_LATEST.to_string()
}

pub fn parse_version(raw: &str) -> Option<(u64, u64, u64)> {
    let trimmed = raw.trim().trim_start_matches('v').trim_start_matches('V');
    let core = trimmed.split(['-', '+']).next().unwrap_or(trimmed);
    let mut parts = core.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next().unwrap_or("0").parse().ok()?;
    let patch = parts.next().unwrap_or("0").parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

pub fn is_newer_version(latest: &str, current: &str) -> bool {
    match (parse_version(latest), parse_version(current)) {
        (Some(latest), Some(current)) => latest > current,
        _ => false,
    }
}

pub fn normalize_version(raw: &str) -> String {
    raw.trim()
        .trim_start_matches('v')
        .trim_start_matches('V')
        .to_string()
}

pub fn platform_asset_name(version: &str) -> Result<String> {
    let version = normalize_version(version);
    if cfg!(windows) && cfg!(target_arch = "x86_64") {
        Ok(format!("osminiai-v{version}-win64.zip"))
    } else if cfg!(target_os = "linux") && cfg!(target_arch = "x86_64") {
        Ok(format!("osminiai-v{version}-linux-x86_64.tar.gz"))
    } else {
        Err(OsMiniError::Invalid(
            "automatic updates are available for Windows x86_64 and Linux x86_64".into(),
        ))
    }
}

pub fn parse_sha256sums(text: &str, asset_name: &str) -> Option<String> {
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() >= 2 && is_sha256(parts[0]) {
            let file = parts[1].trim_start_matches('*');
            let file_name = Path::new(file)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(file);
            if file_name == asset_name || file == asset_name {
                return Some(parts[0].to_ascii_lowercase());
            }
        }
    }
    None
}

fn is_sha256(value: &str) -> bool {
    value.len() == 64 && value.chars().all(|c| c.is_ascii_hexdigit())
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

pub fn verify_archive_sha256(bytes: &[u8], expected: &str) -> Result<()> {
    let actual = sha256_hex(bytes);
    if actual != expected.to_ascii_lowercase() {
        return Err(OsMiniError::Invalid(
            "the downloaded file did not match SHA256SUMS.txt, so the update was cancelled".into(),
        ));
    }
    Ok(())
}

pub async fn fetch_latest_release(api_url: &str) -> Result<ReleaseInfo> {
    let client = check_client()?;
    let response = client
        .get(api_url)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .map_err(|err| OsMiniError::Other(format!("could not reach the update server ({err})")))?;
    if !response.status().is_success() {
        return Err(OsMiniError::Other(format!(
            "the update server returned status {}",
            response.status()
        )));
    }
    let release: Value = response.json().await?;
    resolve_release(&release)
}

pub fn resolve_release(release: &Value) -> Result<ReleaseInfo> {
    let tag = release
        .get("tag_name")
        .and_then(|v| v.as_str())
        .ok_or_else(|| OsMiniError::Invalid("the latest release has no version tag".into()))?;
    let version = normalize_version(tag);
    if parse_version(&version).is_none() {
        return Err(OsMiniError::Invalid(format!(
            "could not read the latest version number ({tag})"
        )));
    }
    let asset_name = platform_asset_name(&version)?;
    let assets = release
        .get("assets")
        .and_then(|v| v.as_array())
        .ok_or_else(|| OsMiniError::NotFound("the latest release has no download files".into()))?;
    let mut asset_url = None;
    let mut checksums_url = None;
    for asset in assets {
        let name = asset.get("name").and_then(|v| v.as_str()).unwrap_or("");
        let url = asset
            .get("browser_download_url")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if name == asset_name {
            asset_url = Some(url.to_string());
        }
        if name == "SHA256SUMS.txt" {
            checksums_url = Some(url.to_string());
        }
    }
    let asset_url = asset_url.ok_or_else(|| {
        OsMiniError::NotFound(format!(
            "the latest release does not include {asset_name} for this computer"
        ))
    })?;
    let checksums_url = checksums_url.ok_or_else(|| {
        OsMiniError::NotFound("the latest release does not include SHA256SUMS.txt".into())
    })?;
    Ok(ReleaseInfo {
        newer: is_newer_version(&version, current_version()),
        version,
        tag: tag.to_string(),
        asset_name,
        asset_url,
        checksums_url,
    })
}

pub(crate) struct DownloadedArchive {
    pub(crate) archive_path: PathBuf,
}

pub(crate) async fn download_verified_archive<F>(
    info: &ReleaseInfo,
    work: &Path,
    mut progress: F,
) -> Result<DownloadedArchive>
where
    F: FnMut(UpdatePhase, String),
{
    fs::create_dir_all(work)?;
    progress(
        UpdatePhase::Downloading,
        format!("Downloading OSminiAI v{}...", info.version),
    );
    let checksums = download_bytes(&info.checksums_url).await?;
    let checksums_text = String::from_utf8_lossy(&checksums);
    let expected = parse_sha256sums(&checksums_text, &info.asset_name).ok_or_else(|| {
        OsMiniError::Invalid(format!(
            "SHA256SUMS.txt does not list a checksum for {}",
            info.asset_name
        ))
    })?;
    let archive_bytes = download_bytes(&info.asset_url).await?;
    progress(
        UpdatePhase::Verifying,
        "Checking the download is authentic...".into(),
    );
    verify_archive_sha256(&archive_bytes, &expected)?;
    let archive_path = work.join(&info.asset_name);
    fs::write(&archive_path, &archive_bytes)?;
    fs::write(work.join("SHA256SUMS.txt"), checksums)?;
    Ok(DownloadedArchive { archive_path })
}

async fn download_bytes(url: &str) -> Result<Vec<u8>> {
    check_download_url(url)?;
    let client = download_client()?;
    let response = client.get(url).send().await?;
    if !response.status().is_success() {
        return Err(OsMiniError::Other(format!(
            "download failed with status {}",
            response.status()
        )));
    }
    if let Some(len) = response.content_length() {
        if len > MAX_ARCHIVE_BYTES {
            return Err(OsMiniError::Limit(
                "the update download exceeds the 512 MiB archive limit".into(),
            ));
        }
    }
    let bytes = response.bytes().await?;
    if bytes.len() as u64 > MAX_ARCHIVE_BYTES {
        return Err(OsMiniError::Limit(
            "the update download exceeds the 512 MiB archive limit".into(),
        ));
    }
    Ok(bytes.to_vec())
}

fn check_download_url(url: &str) -> Result<()> {
    if url.starts_with("https://") {
        return Ok(());
    }
    if url.starts_with("http://127.0.0.1")
        || url.starts_with("http://localhost")
        || url.starts_with("http://[::1]")
    {
        return Ok(());
    }
    Err(OsMiniError::Invalid(format!(
        "refusing to download an update from {url}"
    )))
}

fn check_client() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .user_agent(format!("OSminiAI/{}", current_version()))
        .timeout(Duration::from_secs(CHECK_TIMEOUT_SECS))
        .connect_timeout(Duration::from_secs(CHECK_CONNECT_TIMEOUT_SECS))
        .build()?)
}

fn download_client() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .user_agent(format!("OSminiAI/{}", current_version()))
        .timeout(Duration::from_secs(DOWNLOAD_TIMEOUT_SECS))
        .connect_timeout(Duration::from_secs(CHECK_CONNECT_TIMEOUT_SECS))
        .build()?)
}

pub fn extract_osminiai_binary(archive: &Path, dest: &Path) -> Result<PathBuf> {
    fs::create_dir_all(dest)?;
    let name = archive
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if name.ends_with(".zip") {
        extract_zip(archive, dest)?;
    } else if name.ends_with(".tar.gz") || name.ends_with(".tgz") {
        extract_tar_gz(archive, dest)?;
    } else {
        return Err(OsMiniError::Invalid(format!(
            "unsupported update archive: {}",
            archive.display()
        )));
    }
    find_extracted_binary(dest)
}

fn extract_zip(archive: &Path, dest: &Path) -> Result<()> {
    let file = File::open(archive)?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| OsMiniError::Invalid(e.to_string()))?;
    for i in 0..zip.len() {
        let mut entry = zip
            .by_index(i)
            .map_err(|e| OsMiniError::Invalid(e.to_string()))?;
        let name = entry.name().replace('\\', "/");
        if entry.is_dir() || name.ends_with('/') {
            fs::create_dir_all(safe_join(dest, name.trim_end_matches('/'))?)?;
            continue;
        }
        let out_path = safe_join(dest, &name)?;
        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut out = File::create(&out_path)?;
        std::io::copy(&mut entry, &mut out)?;
        #[cfg(unix)]
        if let Some(mode) = entry.unix_mode() {
            use std::os::unix::fs::PermissionsExt;
            let perms = if mode & 0o111 != 0 {
                (mode & 0o777) | 0o700
            } else {
                (mode & 0o777) | 0o600
            };
            out.set_permissions(fs::Permissions::from_mode(perms))?;
        }
    }
    Ok(())
}

#[cfg(unix)]
fn safe_symlink_target(dest: &Path, out_path: &Path, link: &Path) -> Result<()> {
    use std::path::Component;
    if link.is_absolute() {
        return Err(OsMiniError::Invalid(
            "archive symlink target cannot be absolute".into(),
        ));
    }
    let rel_parent = out_path
        .parent()
        .and_then(|p| p.strip_prefix(dest).ok())
        .unwrap_or_else(|| Path::new(""));
    let mut depth: isize = 0;
    for comp in rel_parent.components().chain(link.components()) {
        match comp {
            Component::Normal(_) => depth += 1,
            Component::CurDir => {}
            Component::ParentDir => {
                depth -= 1;
                if depth < 0 {
                    return Err(OsMiniError::Invalid(
                        "archive symlink target escapes destination".into(),
                    ));
                }
            }
            Component::RootDir | Component::Prefix(_) => {
                return Err(OsMiniError::Invalid(
                    "archive symlink target cannot be absolute".into(),
                ));
            }
        }
    }
    Ok(())
}

fn extract_tar_gz(archive: &Path, dest: &Path) -> Result<()> {
    let file = File::open(archive)?;
    let decoder = flate2::read::GzDecoder::new(file);
    let mut tar = tar::Archive::new(decoder);
    for entry in tar.entries()? {
        let mut entry = entry?;
        let entry_type = entry.header().entry_type();
        let path = entry.path()?.to_string_lossy().replace('\\', "/");
        if entry_type.is_dir() || path.ends_with('/') {
            let trimmed = path.trim_end_matches('/');
            if !trimmed.is_empty() && trimmed != "." {
                fs::create_dir_all(safe_join(dest, trimmed)?)?;
            }
            continue;
        }
        if entry_type.is_symlink() {
            let out_path = safe_join(dest, &path)?;
            if let Some(parent) = out_path.parent() {
                fs::create_dir_all(parent)?;
            }
            #[cfg(unix)]
            if let Some(link) = entry.link_name()? {
                safe_symlink_target(dest, &out_path, &link)?;
                let _ = fs::remove_file(&out_path);
                std::os::unix::fs::symlink(link, &out_path)?;
            }
            continue;
        }
        if entry_type.is_hard_link() {
            let out_path = safe_join(dest, &path)?;
            if let Some(parent) = out_path.parent() {
                fs::create_dir_all(parent)?;
            }
            if let Some(link) = entry.link_name()? {
                let target = safe_join(dest, &link.to_string_lossy().replace('\\', "/"))?;
                let _ = fs::remove_file(&out_path);
                if fs::hard_link(&target, &out_path).is_err() && target.exists() {
                    fs::copy(&target, &out_path)?;
                }
            }
            continue;
        }
        if !(entry_type.is_file() || entry_type.is_gnu_sparse() || entry_type.is_contiguous()) {
            continue;
        }
        let out_path = safe_join(dest, &path)?;
        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut out = File::create(&out_path)?;
        std::io::copy(&mut entry, &mut out)?;
        #[cfg(unix)]
        if let Ok(mode) = entry.header().mode() {
            use std::os::unix::fs::PermissionsExt;
            let perms = if mode & 0o111 != 0 {
                (mode & 0o777) | 0o700
            } else {
                (mode & 0o777) | 0o600
            };
            out.set_permissions(fs::Permissions::from_mode(perms))?;
        }
    }
    Ok(())
}

#[cfg(any(windows, test))]
mod windows;
#[cfg(windows)]
pub use windows::startup_repair;

#[cfg(windows)]
pub(crate) use windows::{bundle as replace_windows_bundle, prepare_managed_browser};

fn find_extracted_binary(root: &Path) -> Result<PathBuf> {
    let preferred = expected_binary_name();
    if let Some(found) = find_file_named(root, preferred) {
        return Ok(found);
    }
    #[cfg(not(windows))]
    if let Some(found) = find_file_named(root, "osminiai.exe") {
        return Ok(found);
    }
    Err(OsMiniError::NotFound(format!(
        "the update archive does not contain {preferred}"
    )))
}

fn find_file_named(root: &Path, name: &str) -> Option<PathBuf> {
    walkdir::WalkDir::new(root)
        .into_iter()
        .flatten()
        .filter(|entry| entry.file_type().is_file() && entry.file_name() == name)
        .map(|entry| entry.into_path())
        .min_by_key(|p| p.components().count())
}

fn expected_binary_name() -> &'static str {
    if cfg!(windows) {
        "osminiai.exe"
    } else {
        "osminiai"
    }
}

fn safe_join(root: &Path, relative: &str) -> Result<PathBuf> {
    crate::tools::safe_join(root, relative)
}

pub fn leftover_old_path(exe: &Path) -> PathBuf {
    let mut raw = exe.as_os_str().to_os_string();
    raw.push(".old");
    PathBuf::from(raw)
}

pub fn cleanup_leftover_old_binary() {
    if let Ok(exe) = std::env::current_exe() {
        #[cfg(windows)]
        if let Some(dir) = exe.parent() {
            windows::cleanup(dir);
        }
        #[cfg(not(windows))]
        let _ = fs::remove_file(leftover_old_path(&exe));
    }
}

pub fn target_executable() -> Result<PathBuf> {
    if let Ok(path) = std::env::var("OSMINIAI_UPDATE_TARGET") {
        if !path.trim().is_empty() {
            return Ok(PathBuf::from(path));
        }
    }
    std::env::current_exe().map_err(Into::into)
}

fn work_dir(exe: &Path) -> Result<PathBuf> {
    if let Some(parent) = exe.parent() {
        let beside = parent.join(".osminiai-update");
        if fs::create_dir_all(&beside).is_ok() {
            return Ok(beside);
        }
    }
    let fallback = std::env::temp_dir().join("osminiai-update");
    fs::create_dir_all(&fallback)?;
    Ok(fallback)
}

pub fn replace_binary(target: &Path, new_bytes: &[u8]) -> Result<()> {
    replace_for_update(target, new_bytes, false).map(|_| ())
}

pub(crate) fn replace_for_update(target: &Path, new_bytes: &[u8], _relaunch: bool) -> Result<bool> {
    if new_bytes.is_empty() {
        return Err(OsMiniError::Invalid(
            "the update archive contained an empty program file".into(),
        ));
    }
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    if let Err(err) = fs::create_dir_all(parent) {
        return Err(permission_or_io(target, err));
    }

    #[cfg(windows)]
    {
        let mut batch = windows::Batch::default();
        batch.replace(target, new_bytes)?;
        batch.finish(_relaunch)
    }
    #[cfg(not(windows))]
    {
        replace_binary_unix(target, new_bytes).map(|_| false)
    }
}

#[cfg(not(windows))]
fn replace_binary_unix(target: &Path, new_bytes: &[u8]) -> Result<()> {
    let staged = staged_path(target);
    if let Err(err) = write_new_binary(&staged, new_bytes) {
        let _ = fs::remove_file(&staged);
        return Err(err);
    }
    if let Err(err) = fs::rename(&staged, target) {
        let _ = fs::remove_file(&staged);
        return Err(permission_or_io(target, err));
    }
    Ok(())
}

#[cfg(not(windows))]
fn staged_path(target: &Path) -> PathBuf {
    let mut raw = target.as_os_str().to_os_string();
    raw.push(".update-new");
    PathBuf::from(raw)
}

#[cfg(not(windows))]
fn write_new_binary(path: &Path, new_bytes: &[u8]) -> Result<()> {
    let mut file = File::create(path).map_err(|err| permission_or_io(path, err))?;
    file.write_all(new_bytes)
        .map_err(|err| permission_or_io(path, err))?;
    file.sync_all().ok();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755))
            .map_err(|err| permission_or_io(path, err))?;
    }
    Ok(())
}

fn permission_or_io(path: &Path, err: std::io::Error) -> OsMiniError {
    #[cfg(windows)]
    return windows::error(path, err);
    #[cfg(not(windows))]
    if err.kind() == std::io::ErrorKind::PermissionDenied {
        OsMiniError::Permission(format!(
            "OSminiAI could not install the update because {} is read-only or protected. Download the new version from {RELEASES_PAGE}",
            path.display()
        ))
    } else {
        OsMiniError::Other(format!(
            "OSminiAI could not install the update ({err}). Download the new version from {RELEASES_PAGE}"
        ))
    }
}

pub fn spawn_relaunch(args: &[OsString]) -> Result<()> {
    let exe = std::env::current_exe()?;
    std::process::Command::new(exe)
        .args(args)
        .spawn()
        .map_err(|err| {
            OsMiniError::Other(format!(
                "OSminiAI installed the update but could not restart automatically ({err}). Start OSminiAI again."
            ))
        })?;
    Ok(())
}

pub async fn run_cli_update(home: &Path, check_only: bool) -> Result<()> {
    cleanup_leftover_old_binary();
    let hub = UpdateHub::new(home.to_path_buf(), false);
    if check_only {
        println!("Checking for updates...");
        match hub.check_now().await {
            Ok(status) => {
                if status.update_available {
                    let latest = status.latest_version.unwrap_or_else(|| "unknown".into());
                    println!(
                        "A newer OSminiAI is available: v{latest} (you have v{}).",
                        current_version()
                    );
                    println!("Run `osminiai update` to download and install it.");
                    println!("Download page: {RELEASES_PAGE}");
                } else {
                    println!("OSminiAI v{} is up to date.", current_version());
                }
                Ok(())
            }
            Err(err) => Err(err),
        }
    } else {
        println!("Checking for the latest OSminiAI release...");
        match hub.install_latest().await {
            Ok(status) => {
                println!("{}", status.message);
                Ok(())
            }
            Err(err) => Err(err),
        }
    }
}

pub fn write_zip_with_binary(path: &Path, binary_name: &str, bytes: &[u8]) -> Result<()> {
    let file = File::create(path)?;
    let mut zip = zip::ZipWriter::new(file);
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    zip.start_file(format!("osminiai-pack/{binary_name}"), options)
        .map_err(|e| OsMiniError::Other(e.to_string()))?;
    zip.write_all(bytes)
        .map_err(|e| OsMiniError::Other(e.to_string()))?;
    zip.finish()
        .map_err(|e| OsMiniError::Other(e.to_string()))?;
    Ok(())
}

pub fn write_tar_gz_with_binary(path: &Path, binary_name: &str, bytes: &[u8]) -> Result<()> {
    let file = File::create(path)?;
    let encoder = flate2::write::GzEncoder::new(file, flate2::Compression::default());
    let mut tar = tar::Builder::new(encoder);
    let mut header = tar::Header::new_gnu();
    header.set_size(bytes.len() as u64);
    header.set_mode(0o755);
    header.set_cksum();
    tar.append_data(
        &mut header,
        format!("osminiai-pack/{binary_name}"),
        Cursor::new(bytes),
    )?;
    tar.finish()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn semver_compares_plain_and_prefixed_versions() {
        assert_eq!(parse_version("1.4.0"), Some((1, 4, 0)));
        assert_eq!(parse_version("v1.4.1"), Some((1, 4, 1)));
        assert_eq!(parse_version("V2.0"), Some((2, 0, 0)));
        assert!(is_newer_version("1.4.1", "1.4.0"));
        assert!(is_newer_version("v1.4.1", "1.4.0"));
        assert!(!is_newer_version("1.4.0", "1.4.0"));
        assert!(!is_newer_version("1.4.0", "v1.4.1"));
        assert!(is_newer_version("1.10.0", "1.9.9"));
        assert!(!is_newer_version("not-a-version", "1.4.0"));
    }

    #[test]
    fn sha256sums_parses_matching_asset_and_rejects_mismatch() {
        let text = "\
aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa  osminiai-v1.4.1-linux-x86_64.tar.gz
bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb *osminiai-v1.4.1-win64.zip
";
        assert_eq!(
            parse_sha256sums(text, "osminiai-v1.4.1-linux-x86_64.tar.gz").as_deref(),
            Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
        );
        assert_eq!(
            parse_sha256sums(text, "osminiai-v1.4.1-win64.zip").as_deref(),
            Some("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb")
        );
        assert!(parse_sha256sums(text, "missing.tar.gz").is_none());

        let archive = b"osminiai-archive-bytes";
        let actual = sha256_hex(archive);
        assert_ne!(
            actual,
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
        );
        let good = format!("{actual}  demo.tar.gz\n");
        assert_eq!(
            parse_sha256sums(&good, "demo.tar.gz").as_deref(),
            Some(actual.as_str())
        );
        assert!(verify_archive_sha256(archive, &actual).is_ok());
        let err = verify_archive_sha256(
            archive,
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        )
        .unwrap_err();
        assert!(err.to_string().contains("SHA256SUMS.txt"));
    }

    #[test]
    fn extracts_binary_from_zip_and_tar_gz() {
        let dir = tempdir().unwrap();
        let native = if cfg!(windows) {
            "osminiai.exe"
        } else {
            "osminiai"
        };
        let foreign = if cfg!(windows) {
            "osminiai"
        } else {
            "osminiai.exe"
        };

        let compress_archive_zip = dir.path().join("osminiai-v9.9.13-win64.zip");
        {
            let file = File::create(&compress_archive_zip).unwrap();
            let mut zip = zip::ZipWriter::new(file);
            let options = zip::write::SimpleFileOptions::default();
            zip.add_directory("osminiai-v9.9.13-win64\\", options).unwrap();
            zip.start_file("osminiai-v9.9.13-win64\\osminiai.exe", options).unwrap();
            zip.write_all(b"windows-binary").unwrap();
            zip.start_file("osminiai-v9.9.13-win64\\OSminiAI-Desktop.exe", options).unwrap();
            zip.write_all(b"desktop-bytes").unwrap();
            zip.finish().unwrap();
        }
        let windows_out = dir.path().join("windows-out");
        let extracted = extract_osminiai_binary(&compress_archive_zip, &windows_out).unwrap();
        assert_eq!(
            extracted,
            windows_out.join("osminiai-v9.9.13-win64").join("osminiai.exe")
        );
        assert_eq!(fs::read(&extracted).unwrap(), b"windows-binary");
        assert_eq!(
            fs::read(windows_out.join("osminiai-v9.9.13-win64").join("OSminiAI-Desktop.exe"))
                .unwrap(),
            b"desktop-bytes"
        );

        for (name, is_zip) in [
            ("osminiai-v9.9.9-win64.zip", true),
            ("osminiai-v9.9.9-linux-x86_64.tar.gz", false),
        ] {
            let archive = dir.path().join(name);
            if is_zip {
                write_zip_with_binary(&archive, native, b"native-bytes").unwrap();
            } else {
                write_tar_gz_with_binary(&archive, native, b"native-bytes").unwrap();
            }
            let out = dir.path().join(format!("{name}.out"));
            let extracted = extract_osminiai_binary(&archive, &out).unwrap();
            assert_eq!(extracted, out.join("osminiai-pack").join(native));
            assert_eq!(fs::read(&extracted).unwrap(), b"native-bytes");
        }

        let desktop_only = dir.path().join("osminiai-v9.9.9-win64.zip");
        write_zip_with_binary(&desktop_only, "OSminiAI-Desktop.exe", b"desktop-only").unwrap();
        let err = extract_osminiai_binary(&desktop_only, &dir.path().join("desktop-only-out"))
            .unwrap_err();
        assert!(matches!(err, OsMiniError::NotFound(_)), "{err:?}");
        assert!(err.to_string().contains(native), "{err}");

        let foreign_zip = dir.path().join("foreign.zip");
        write_zip_with_binary(&foreign_zip, foreign, b"foreign-bytes").unwrap();
        let foreign_tar = dir.path().join("foreign.tar.gz");
        write_tar_gz_with_binary(&foreign_tar, foreign, b"foreign-bytes").unwrap();
        for archive in [&foreign_zip, &foreign_tar] {
            let result = extract_osminiai_binary(archive, &dir.path().join("foreign-out"));
            if cfg!(windows) {
                let err = result.unwrap_err();
                assert!(matches!(err, OsMiniError::NotFound(_)), "{err:?}");
                assert!(err.to_string().contains("osminiai.exe"), "{err}");
            } else {
                assert_eq!(fs::read(result.unwrap()).unwrap(), b"foreign-bytes");
            }
        }
    }

    #[test]
    fn zip_slip_paths_are_rejected() {
        let dir = tempdir().unwrap();
        let zip_path = dir.path().join("evil.zip");
        let file = File::create(&zip_path).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file("../escape.txt", options).unwrap();
        zip.write_all(b"nope").unwrap();
        zip.finish().unwrap();
        let err = extract_osminiai_binary(&zip_path, &dir.path().join("out")).unwrap_err();
        let text = err.to_string();
        assert!(
            text.contains("escape") || text.contains("escapes") || text.contains("path"),
            "{text}"
        );
    }

    #[test]
    fn replace_binary_writes_executable_and_cleans_old_name() {
        let dir = tempdir().unwrap();
        let target = dir.path().join(if cfg!(windows) {
            "osminiai.exe"
        } else {
            "osminiai"
        });
        fs::write(&target, b"old-bytes").unwrap();
        replace_binary(&target, b"new-bytes").unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"new-bytes");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&target).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o755);
        }
        let old = leftover_old_path(&target);
        assert!(!old.exists());
    }

    #[test]
    fn update_prefs_default_to_auto_update_on() {
        let dir = tempdir().unwrap();
        let loaded = UpdatePrefs::load(dir.path());
        assert!(loaded.auto_update);
        UpdatePrefs { auto_update: false }.save(dir.path());
        assert!(!UpdatePrefs::load(dir.path()).auto_update);
    }

    #[test]
    fn resolve_release_picks_platform_asset_and_checksums() {
        let version = "9.9.9";
        let asset = platform_asset_name(version).unwrap();
        let release = json!({
            "tag_name": format!("v{version}"),
            "assets": [
                {"name": asset, "browser_download_url": "https://example.test/archive"},
                {"name": "SHA256SUMS.txt", "browser_download_url": "https://example.test/SHA256SUMS.txt"}
            ]
        });
        let info = resolve_release(&release).unwrap();
        assert_eq!(info.version, version);
        assert!(info.newer);
        assert_eq!(info.asset_name, asset);
        assert_eq!(info.checksums_url, "https://example.test/SHA256SUMS.txt");
    }
}
