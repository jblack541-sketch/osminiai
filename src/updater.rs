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
    local_api: Option<reqwest::Url>,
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
        self.install_latest_with_options(false).await
    }

    pub async fn install_latest_with_options(&self, force: bool) -> Result<UpdateStatus> {
        if !self.begin_work() {
            return Ok(self.snapshot());
        }
        let outcome = self.install_latest_inner(force).await;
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

    async fn install_latest_inner(&self, force: bool) -> Result<UpdateStatus> {
        let target = target_executable()?;
        self.install_from_api_for_target(
            &latest_release_url(),
            &target,
            force,
            crate::desktop::linux_display_available(),
        )
        .await
    }

    async fn install_from_api_for_target(
        &self,
        api_url: &str,
        target: &Path,
        force: bool,
        has_display: bool,
    ) -> Result<UpdateStatus> {
        self.set_phase(
            UpdatePhase::Checking,
            "Checking for updates...".into(),
            None,
        );
        let info = fetch_latest_release(api_url).await?;
        self.apply_release(&info, UpdatePhase::Available);
        let needs_desktop_repair = needs_linux_desktop_repair(target, has_display);
        let same_or_newer = info.newer
            || parse_version(&info.version)
                .zip(parse_version(current_version()))
                .is_some_and(|(latest, current)| latest >= current);
        let repair_desktop = !info.newer && needs_desktop_repair && same_or_newer;
        if !info.newer && !force && !repair_desktop {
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

        let downloading_message = if repair_desktop {
            format!(
                "Installing missing desktop app for OSminiAI v{}...",
                info.version
            )
        } else if !info.newer {
            format!("Reinstalling OSminiAI v{}...", info.version)
        } else {
            format!("Updating to v{}...", info.version)
        };
        self.set_phase(UpdatePhase::Downloading, downloading_message, None);
        let work = work_dir(target)?;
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
        let deferred = windows::bundle(&new_binary, target, relaunch)?;
        #[cfg(not(windows))]
        let deferred = {
            if !crate::auto_update::install_managed_archive(
                target,
                &downloaded.archive_path,
                &info.version,
            )? {
                install_unix_release(&new_binary, target)?;
            }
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
            let done_message = if repair_desktop {
                format!(
                    "OSminiAI v{} desktop components installed. Start OSminiAI again to open the desktop app.",
                    info.version
                )
            } else if !info.newer {
                format!(
                    "OSminiAI v{} reinstalled. Start OSminiAI again to use the refreshed installation.",
                    info.version
                )
            } else {
                format!(
                    "OSminiAI v{} is installed. Start OSminiAI again to use the new version.",
                    info.version
                )
            };
            self.set_phase(UpdatePhase::UpToDate, done_message, None);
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

/// True when running on a graphical Linux desktop and `osminiai-desktop` is missing beside
/// the installed `osminiai` executable (for example after an unmanaged v1.9.17 -> v1.9.18
/// single-binary update).
pub fn needs_desktop_bundle_repair(is_linux: bool, target: &Path, has_display: bool) -> bool {
    is_linux && has_display && crate::desktop::desktop_exe_beside(target).is_none()
}

pub fn needs_linux_desktop_repair(target: &Path, has_display: bool) -> bool {
    needs_desktop_bundle_repair(cfg!(target_os = "linux"), target, has_display)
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
    } else if cfg!(target_os = "linux") && cfg!(target_arch = "aarch64") {
        Ok(format!("osminiai-v{version}-linux-arm64.tar.gz"))
    } else {
        Err(OsMiniError::Invalid(
            "automatic updates are available for Windows x86_64, Linux x86_64 and Linux ARM64".into(),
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
    let local_api = local_update_api(api_url);
    let client = update_client(api_url, local_api.as_ref(), CHECK_TIMEOUT_SECS)?;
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
    let mut info = resolve_release(&release)?;
    info.local_api = local_api;
    Ok(info)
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
        local_api: None,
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
    let checksums = download_bytes(&info.checksums_url, info.local_api.as_ref()).await?;
    let checksums_text = String::from_utf8_lossy(&checksums);
    let expected = parse_sha256sums(&checksums_text, &info.asset_name).ok_or_else(|| {
        OsMiniError::Invalid(format!(
            "SHA256SUMS.txt does not list a checksum for {}",
            info.asset_name
        ))
    })?;
    let archive_bytes = download_bytes(&info.asset_url, info.local_api.as_ref()).await?;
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

async fn download_bytes(url: &str, local_api: Option<&reqwest::Url>) -> Result<Vec<u8>> {
    let client = update_client(url, local_api, DOWNLOAD_TIMEOUT_SECS)?;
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

fn local_update_api(api: &str) -> Option<reqwest::Url> {
    let url = reqwest::Url::parse(api).ok()?;
    (url.scheme() == "http"
        && matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]")))
    .then_some(url)
}

fn update_client(url: &str, local_api: Option<&reqwest::Url>, timeout: u64) -> Result<reqwest::Client> {
    let builder = reqwest::Client::builder()
        .user_agent(format!("OSminiAI/{}", current_version()))
        .timeout(Duration::from_secs(timeout))
        .connect_timeout(Duration::from_secs(CHECK_CONNECT_TIMEOUT_SECS));
    // Only an explicitly selected loopback API can authorize HTTP on its own origin.
    if let (Some(api), Some(target)) = (local_api, local_update_api(url)) {
        if api.origin() == target.origin() {
            return Ok(builder.no_proxy().redirect(reqwest::redirect::Policy::none()).build()?);
        }
    }
    if !url.starts_with("https://") {
        return Err(OsMiniError::Invalid(format!("refusing insecure update URL {url}")));
    }
    Ok(builder.https_only(true).build()?)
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

mod shipped_files;
mod shipped_hashes;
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


fn normalize_newlines(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\r' && i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
            out.push(b'\n');
            i += 2;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    out
}

fn is_program_rel(rel: &str) -> bool {
    let name = rel.rsplit('/').next().unwrap_or(rel).to_ascii_lowercase();
    matches!(
        name.as_str(),
        "osminiai"
            | "osminiai.exe"
            | "osminiai-desktop"
            | "osminiai-desktop.exe"
            | "osminiai-tailnet"
            | "osminiai-tailnet.exe"
    ) || rel == "osminibrowser"
        || rel.starts_with("osminibrowser/")
        || rel == "vrooom"
        || rel.starts_with("vrooom/")
}

fn protected_user_path(rel: &str) -> bool {
    rel.split('/').any(|part| {
        let name = part.to_ascii_lowercase();
        name == ".osminiai" || name == ".env" || name.starts_with(".env.")
    })
}

fn matches_shipped_text_hash(rel: &str, bytes: &[u8]) -> bool {
    let hash = sha256_hex(bytes);
    if shipped_hashes::shipped_text_hash(rel, &hash) {
        return true;
    }
    let lf_bytes = normalize_newlines(bytes);
    let lf = sha256_hex(&lf_bytes);
    if shipped_hashes::shipped_text_hash(rel, &lf) {
        return true;
    }
    let mut crlf_bytes = Vec::with_capacity(lf_bytes.len() * 2);
    for b in lf_bytes {
        if b == b'\n' {
            crlf_bytes.push(b'\r');
        }
        crlf_bytes.push(b);
    }
    let crlf = sha256_hex(&crlf_bytes);
    shipped_hashes::shipped_text_hash(rel, &crlf)
}

fn should_replace_release_file(rel: &str, source: &Path, dest: &Path) -> Result<bool> {
    if protected_user_path(rel) {
        return Ok(false);
    }
    if !dest.exists() {
        return Ok(true);
    }
    if !dest.is_file() {
        return Ok(false);
    }
    let incoming = fs::read(source)?;
    let installed = fs::read(dest)?;
    if incoming == installed || normalize_newlines(&incoming) == normalize_newlines(&installed) {
        return Ok(false);
    }
    if is_program_rel(rel) {
        return Ok(true);
    }
    Ok(matches_shipped_text_hash(rel, &installed))
}

pub fn repair_stale_shipped_files(install_dir: &Path) -> Vec<String> {
    let mut repaired = Vec::new();
    for &(rel, current_bytes, executable) in shipped_files::SHIPPED_FILES {
        let dest = install_dir.join(rel);
        if !dest.is_file() {
            continue;
        }
        let Ok(installed) = fs::read(&dest) else {
            continue;
        };
        if installed == current_bytes
            || normalize_newlines(&installed) == normalize_newlines(current_bytes)
        {
            continue;
        }
        if !matches_shipped_text_hash(rel, &installed) {
            continue;
        }
        let Some(parent) = dest.parent() else {
            continue;
        };
        let Ok(mut tmp) = tempfile::NamedTempFile::new_in(parent) else {
            continue;
        };
        if tmp.write_all(current_bytes).is_err() || tmp.flush().is_err() {
            continue;
        }
        let _ = executable;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = if executable { 0o755 } else { 0o644 };
            let _ = fs::set_permissions(tmp.path(), fs::Permissions::from_mode(mode));
        }
        if tmp.persist(&dest).is_ok() {
            repaired.push(rel.to_string());
        }
    }
    repaired
}

pub fn repair_stale_shipped_files_near_exe() -> Vec<String> {
    if matches!(
        std::env::var("OSMINIAI_NO_REPAIR").ok().as_deref(),
        Some("1") | Some("true") | Some("TRUE") | Some("yes") | Some("YES")
    ) {
        return Vec::new();
    }
    let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
    else {
        return Vec::new();
    };
    let repaired = repair_stale_shipped_files(&dir);
    if !repaired.is_empty() {
        eprintln!(
            "OSminiAI: refreshed {} older shipped setup file(s).",
            repaired.len()
        );
    }
    repaired
}

pub(crate) fn release_updates(new_binary: &Path, target: &Path) -> Result<Vec<(PathBuf, PathBuf)>> {
    let root = new_binary
        .parent()
        .ok_or_else(|| OsMiniError::Invalid("update archive has no release folder".into()))?;
    let dir = target
        .parent()
        .ok_or_else(|| OsMiniError::Invalid("installed program has no folder".into()))?;
    let mut updates = Vec::new();
    for entry in walkdir::WalkDir::new(root).follow_links(false) {
        let entry = entry.map_err(|e| OsMiniError::Other(e.to_string()))?;
        if !entry.file_type().is_file() {
            continue;
        }
        let rel = entry
            .path()
            .strip_prefix(root)
            .map_err(|e| OsMiniError::Other(e.to_string()))?;
        let rel_text = rel.to_string_lossy().replace('\\', "/");
        if rel_text == ".osminiai-version" || rel_text == ".osminiai-archive-sha256" {
            // installer markers are not program files
            continue;
        }
        if protected_user_path(&rel_text) {
            continue;
        }
        let target_is_other_program = target
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|name| {
                matches!(
                    name.to_ascii_lowercase().as_str(),
                    "osminiai-desktop"
                        | "osminiai-desktop.exe"
                        | "osminiai-tailnet"
                        | "osminiai-tailnet.exe"
                )
            });
        let dest = if entry.path() == new_binary && !target_is_other_program {
            target.to_path_buf()
        } else {
            dir.join(rel)
        };
        if should_replace_release_file(&rel_text, entry.path(), &dest)? {
            updates.push((entry.path().to_path_buf(), dest));
        }
    }
    Ok(updates)
}

#[cfg(not(windows))]
pub(crate) fn install_unix_release(new_binary: &Path, target: &Path) -> Result<()> {
    let updates = release_updates(new_binary, target)?;
    if updates.is_empty() {
        return Ok(());
    }
    let mut staged = Vec::new();
    for (source, dest) in &updates {
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        let stage = staged_path(dest);
        fs::copy(source, &stage).map_err(|e| permission_or_io(&stage, e))?;
        if let Ok(meta) = fs::metadata(source) {
            let _ = fs::set_permissions(&stage, meta.permissions());
        }
        #[cfg(unix)]
        if dest
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| matches!(n, "osminiai" | "osminiai-desktop" | "osminiai-tailnet"))
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&stage, fs::Permissions::from_mode(0o755));
        }
        staged.push((stage, dest.clone()));
    }
    let mut backups: Vec<(PathBuf, PathBuf)> = Vec::new();
    let mut installed: Vec<(PathBuf, PathBuf)> = Vec::new();
    let result = (|| -> Result<()> {
        for (stage, dest) in &staged {
            if dest.exists() {
                let backup = {
                    let mut raw = dest.as_os_str().to_os_string();
                    raw.push(format!(".old-{}", std::process::id()));
                    PathBuf::from(raw)
                };
                let _ = backup;
                fs::rename(dest, &backup).map_err(|e| permission_or_io(dest, e))?;
                backups.push((backup, dest.clone()));
            }
            fs::rename(stage, dest).map_err(|e| permission_or_io(dest, e))?;
            installed.push((stage.clone(), dest.clone()));
        }
        Ok(())
    })();
    if let Err(err) = result {
        for (_, dest) in installed.iter().rev() {
            let _ = fs::remove_file(dest);
        }
        for (backup, dest) in backups.iter().rev() {
            let _ = fs::rename(backup, dest);
        }
        for (stage, _) in &staged {
            let _ = fs::remove_file(stage);
        }
        return Err(err);
    }
    for (backup, _) in backups {
        let _ = fs::remove_file(backup);
    }
    Ok(())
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

pub fn relaunch_exe_path(exe: &Path) -> PathBuf {
    if let Some(root) = crate::auto_update::detect_managed_root(exe) {
        if let Some(name) = exe.file_name() {
            let current_exe = root.join("current").join(name);
            if current_exe.is_file() {
                return current_exe;
            }
        }
    }
    exe.to_path_buf()
}

pub fn spawn_relaunch(args: &[OsString]) -> Result<()> {
    let exe = relaunch_exe_path(&std::env::current_exe()?);
    #[cfg(windows)]
    {
        return spawn_relaunch_windows(&exe, args);
    }
    #[cfg(not(windows))]
    {
        std::process::Command::new(&exe)
            .args(args)
            .current_dir(exe.parent().unwrap_or_else(|| Path::new(".")))
            .spawn()
            .map_err(|err| {
                OsMiniError::Other(format!(
                    "OSminiAI installed the update but could not restart automatically ({err}). Start OSminiAI again."
                ))
            })?;
        Ok(())
    }
}

#[cfg(any(windows, test))]
fn relaunch_job(exe: &Path, args: &[OsString], lookup: impl Fn(&str) -> Option<String>) -> Value {
    let arguments = args
        .iter()
        .map(|arg| {
            let mut quoted = String::from("\"");
            let mut slashes = 0;
            for c in arg.to_string_lossy().chars() {
                if c == '\\' {
                    slashes += 1;
                    continue;
                }
                quoted.push_str(&"\\".repeat(if c == '"' { 2 * slashes + 1 } else { slashes }));
                quoted.push(c);
                slashes = 0;
            }
            quoted.push_str(&"\\".repeat(2 * slashes));
            quoted.push('"');
            quoted
        })
        .collect::<Vec<_>>()
        .join(" ");
    let cwd = exe.parent().unwrap_or_else(|| Path::new("."));
    let mut job = serde_json::json!({
        "parent": std::process::id(),
        "exe": exe,
        "arguments": arguments,
        "cwd": cwd,
    });
    for key in ["OSMINIAI_HOME", "OSMINIAI_UPDATE_API"] {
        if let Some(value) = lookup(key) {
            job["env"][key] = Value::String(value);
        }
    }
    job
}

#[cfg(windows)]
fn spawn_relaunch_windows(exe: &Path, args: &[OsString]) -> Result<()> {
    use std::os::windows::process::CommandExt;
    use std::io::Write;
    use std::process::{Command, Stdio};
    let log = |message: &str| {
        if let Ok(mut file) = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(exe.with_file_name("osminiai-update.log"))
        {
            let _ = writeln!(file, "relaunch pid={} {message}", std::process::id());
        }
    };
    let job = relaunch_job(exe, args, |key| std::env::var(key).ok());
    let path = std::env::temp_dir().join(format!("osminiai-relaunch-{}.json", std::process::id()));
    fs::write(&path, job.to_string())?;
    let script = format!(
        "$path = '{}'\n{}",
        path.display().to_string().replace('\'', "''"),
        include_str!("updater/relaunch.ps1")
    );
    let encoded = {
        use base64::{engine::general_purpose::STANDARD, Engine};
        STANDARD.encode(
            script
                .encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>(),
        )
    };
    let shell = PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into()))
        .join("System32\\WindowsPowerShell\\v1.0\\powershell.exe");
    // Start the waiter through WMI so it is not tied to this process job
    // and stays in the signed-in user's session after this process exits.
    let launcher = {
        use base64::{engine::general_purpose::STANDARD, Engine};
        STANDARD.encode(
            include_str!("updater/launch.ps1")
                .encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>(),
        )
    };
    const NO_WINDOW: u32 = 0x0800_0000;
    const DETACHED: u32 = 0x0000_0008;
    const BREAKAWAY: u32 = 0x0100_0000;
    let command = |script: &str, flags| {
        let mut cmd = Command::new(&shell);
        cmd.creation_flags(flags)
            .args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-EncodedCommand", script])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        cmd
    };
    let error_path = path.with_extension("error");
    let launch = || -> std::io::Result<()> {
        let mut child = command(&launcher, NO_WINDOW)
            .env("OSMINIAI_WORKER", &encoded)
            .env("OSMINIAI_LAUNCH_ERROR", &error_path)
            .spawn()?;
        let start = std::time::Instant::now();
        loop {
            if let Some(status) = child.try_wait()? {
                if status.success() {
                    return Ok(());
                }
                let reason = fs::read_to_string(&error_path).unwrap_or_else(|_| status.to_string());
                return Err(std::io::Error::other(reason));
            }
            if start.elapsed() >= Duration::from_secs(8) {
                let _ = child.kill();
                return Err(std::io::Error::other("WMI launch timed out"));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    let result = launch();
    let _ = fs::remove_file(error_path);
    match result {
        Ok(()) => log("scheduled via WMI"),
        Err(err) => {
            log(&format!("WMI failed ({err}), trying detached launch"));
            let direct = |flags| command(&encoded, NO_WINDOW | DETACHED | flags).spawn();
            let child = direct(BREAKAWAY).or_else(|err| {
                if err.kind() == std::io::ErrorKind::PermissionDenied {
                    direct(0)
                } else {
                    Err(err)
                }
            });
            match child {
                Ok(worker) => log(&format!("scheduled detached worker {}", worker.id())),
                Err(err) => {
                    let _ = fs::remove_file(path);
                    log(&format!("detached launch failed: {err}"));
                    return Err(OsMiniError::Other(format!(
                        "Update installed. Start OSminiAI again because restart failed ({err})."
                    )));
                }
            }
        }
    }
    Ok(())
}

pub async fn run_cli_update(home: &Path, check_only: bool) -> Result<()> {
    run_cli_update_with_options(home, check_only, false).await
}

pub async fn run_cli_update_with_options(home: &Path, check_only: bool, force: bool) -> Result<()> {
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
        match hub.install_latest_with_options(force).await {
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
    fn relaunch_job_forwards_only_update_environment() {
        let exe = Path::new("app/desktop.exe");
        let job = relaunch_job(exe, &["two words".into()], |key| Some(key.to_owned()));
        assert_eq!(job["parent"], std::process::id());
        assert_eq!(job["exe"], "app/desktop.exe");
        assert_eq!(job["cwd"], "app");
        assert_eq!(job["arguments"], r#""two words""#);
        assert_eq!(job["env"], serde_json::json!({
            "OSMINIAI_HOME": "OSMINIAI_HOME",
            "OSMINIAI_UPDATE_API": "OSMINIAI_UPDATE_API"
        }));
        assert!(relaunch_job(exe, &[], |_| None).get("env").is_none());
    }

    #[test]
    fn http_downloads_require_the_configured_loopback_origin() {
        let api = local_update_api("http://127.0.0.1:8888/latest").unwrap();
        let asset = "http://127.0.0.1:8888/asset";
        assert!(update_client(asset, Some(&api), 1).is_ok());
        assert!(update_client(asset, None, 1).is_err());
        assert!(update_client("http://127.0.0.1:8889/asset", Some(&api), 1).is_err());
        assert!(local_update_api("http://127.0.0.1.example.org/latest").is_none());
        assert!(local_update_api("http://localhost@example.org/latest").is_none());
    }

    #[test]
    fn bundled_vrooom_files_are_program_files() {
        assert!(is_program_rel("vrooom/libvulkan_vrooom.so"));
        assert!(is_program_rel("vrooom/vrooom_icd.json"));
    }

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

    #[test]
    fn release_includes_new_docs_and_skill_and_preserves_local_edits() {
        let temp = tempfile::tempdir().unwrap();
        let release = temp.path().join("release");
        let install = temp.path().join("install");
        let binary = release.join("osminiai");
        let target = install.join("osminiai");
        fs::create_dir_all(&release).unwrap();
        fs::write(&binary, b"new").unwrap();
        for rel in ["README.md", "docs/agent-automation.md", "skills/uncapped-fps.json"] {
            let &(_, bytes, _) = shipped_files::SHIPPED_FILES.iter()
                .find(|&&(path, _, _)| path == rel).unwrap();
            assert!(matches_shipped_text_hash(rel, bytes), "{rel}");
            let source = release.join(rel);
            let dest = install.join(rel);
            fs::create_dir_all(source.parent().unwrap()).unwrap();
            fs::write(&source, bytes).unwrap();
            let selected = || release_updates(&binary, &target).unwrap()
                .iter().any(|(_, path)| path == &dest);
            assert!(selected(), "{rel}");
            fs::create_dir_all(dest.parent().unwrap()).unwrap();
            fs::write(&dest, b"user edit").unwrap();
            assert!(!selected(), "{rel}");
            repair_stale_shipped_files(&install);
            assert_eq!(fs::read(dest).unwrap(), b"user edit");
        }
        let skill = crate::skills::get_skill(&release, "uncapped-fps").unwrap();
        assert_eq!(skill.source, "home");
    }

    #[test]
    fn release_update_replaces_old_docs_and_keeps_edited_skills() {
        let temp = tempfile::tempdir().unwrap();
        let release = temp.path().join("release");
        let install = temp.path().join("install");
        fs::create_dir_all(release.join("skills")).unwrap();
        fs::create_dir_all(install.join("skills")).unwrap();
        fs::create_dir_all(install.join(".osminiai")).unwrap();
        fs::write(release.join("osminiai"), b"new-bin").unwrap();
        fs::write(release.join("osminiai-tailnet"), b"new-tailnet").unwrap();
        fs::write(release.join("README.md"), b"new readme\n").unwrap();
        fs::write(release.join("skills/page-snapshot.json"), b"{\"name\":\"new\"}\n").unwrap();
        fs::write(release.join("skills/blender-preview.json"), b"new blender skill\n").unwrap();
        fs::write(install.join("osminiai"), b"old-bin").unwrap();
        fs::write(install.join("osminiai-tailnet"), b"old-tailnet").unwrap();
        // Current README.md is itself a previously shipped README, so it stands in for an older install.
        fs::write(install.join("README.md"), include_bytes!("../README.md")).unwrap();
        fs::write(install.join("skills/page-snapshot.json"), b"{\"name\":\"user edit\"}\n").unwrap();
        fs::write(install.join("skills/blender-preview.json"), include_bytes!("../skills/blender-preview.json")).unwrap();
        fs::write(install.join(".osminiai/memory.redb"), b"user-data").unwrap();
        let updates = release_updates(&release.join("osminiai"), &install.join("osminiai")).unwrap();
        let names: Vec<String> = updates
            .iter()
            .map(|(_, dest)| dest.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert!(names.iter().any(|n| n == "osminiai-tailnet"), "{names:?}");
        assert!(names.iter().any(|n| n == "README.md"), "{names:?}");
        assert!(!names.iter().any(|n| n == "page-snapshot.json"), "{names:?}");
        assert!(names.iter().any(|n| n == "blender-preview.json"), "{names:?}");
        assert!(!updates.iter().any(|(_, dest)| dest
            .components()
            .any(|c| c.as_os_str() == ".osminiai")));
    }

    const V1_9_16_SETUP_FREE_STACK_JSON: &[u8] = concat!(
        "{\n",
        "  \"name\": \"setup-free-stack\",\n",
        "  \"description\": \"Write the setup message for any assistant. Start with one free cloud key or private local Ollama. This step does not install software or read keys.\",\n",
        "  \"inputs\": {\n",
        "    \"playbook\": {\n",
        "      \"type\": \"string\",\n",
        "      \"description\": \"File name for the setup message in the workspace\",\n",
        "      \"required\": false,\n",
        "      \"default\": \"setup-free-stack-playbook.md\"\n",
        "    }\n",
        "  },\n",
        "  \"snapshot_before\": true,\n",
        "  \"rollback_on_error\": true,\n",
        "  \"steps\": [\n",
        "    {\n",
        "      \"id\": \"write-playbook\",\n",
        "      \"action\": \"vfs_write\",\n",
        "      \"args\": {\n",
        "        \"path\": \"{{playbook}}\",\n",
        "        \"content\": \"Set up my OSminiAI workstation and resume any earlier setup. Use the guide AGENT-SETUP.md in my existing free-ai-stack folder. If you can't find that folder, read https://raw.githubusercontent.com/jblack541-sketch/osminiai/main/free-ai-stack/AGENT-SETUP.md and get the files from https://github.com/jblack541-sketch/osminiai/archive/refs/heads/main.zip. Ask me in everyday words what I want to do, check what my computer can run, and recommend only what I need from these parts: my PC for agents, private chat and pictures; free cloud AI; a cloud graphics card for heavy jobs; and an optional free cloud server for when my PC is off. Set up and test one part at a time. If you can run commands on my computer, do the work yourself; if you can only chat, guide me one step at a time and wait for me. Keep my existing settings. Tell me plainly which steps only I can do: making accounts, entering keys or a payment card, and approving costs. I will enter keys myself into the private .env file; never ask for them in chat or show them. Keep private, personal and adult work on my computer. Ask me before large downloads or anything that can cost money. Finish with a plain summary of what is working, what is not set up and what failed, then help me create my first agent and get one real reply.\"\n",
        "      }\n",
        "    }\n",
        "  ]\n",
        "}\n",
    )
    .as_bytes();

    #[test]
    fn repair_refreshes_stale_shipped_file_and_skips_missing() {
        assert_eq!(
            sha256_hex(V1_9_16_SETUP_FREE_STACK_JSON),
            "19cf28f970936b9ed8e24f4e8ddf76919ea2a2e35ae5e4fa84a4cb1b69044b03"
        );
        let dir = tempdir().unwrap();
        let skill_path = dir.path().join("skills/setup-free-stack.json");
        let crlf_path = dir.path().join("free-ai-stack/skills/setup-free-stack.json");
        fs::create_dir_all(skill_path.parent().unwrap()).unwrap();
        fs::create_dir_all(crlf_path.parent().unwrap()).unwrap();
        fs::write(&skill_path, V1_9_16_SETUP_FREE_STACK_JSON).unwrap();
        let crlf_bytes = String::from_utf8(V1_9_16_SETUP_FREE_STACK_JSON.to_vec())
            .unwrap()
            .replace('\n', "\r\n");
        fs::write(&crlf_path, crlf_bytes.as_bytes()).unwrap();

        let repaired = repair_stale_shipped_files(dir.path());
        assert_eq!(
            repaired,
            vec![
                "free-ai-stack/skills/setup-free-stack.json".to_string(),
                "skills/setup-free-stack.json".to_string(),
            ]
        );
        let expected = include_bytes!("../skills/setup-free-stack.json");
        assert_eq!(fs::read(&skill_path).unwrap(), expected);
        assert_eq!(fs::read(&crlf_path).unwrap(), expected);
        // Must not create files that were not already present in install_dir.
        assert!(!dir.path().join("free-ai-stack/README.md").exists());
    }

    #[test]
    fn repair_preserves_user_edited_and_already_current_files() {
        let dir = tempdir().unwrap();
        let edited_path = dir.path().join("free-ai-stack/README.md");
        let current_path = dir.path().join("skills/setup-free-stack.json");
        fs::create_dir_all(edited_path.parent().unwrap()).unwrap();
        fs::create_dir_all(current_path.parent().unwrap()).unwrap();

        let user_edit = b"# Custom user notes\nDo not overwrite me.\n";
        let current_bytes = include_bytes!("../skills/setup-free-stack.json");
        fs::write(&edited_path, user_edit).unwrap();
        fs::write(&current_path, current_bytes).unwrap();

        let repaired = repair_stale_shipped_files(dir.path());
        assert!(repaired.is_empty(), "{repaired:?}");
        assert_eq!(fs::read(&edited_path).unwrap(), user_edit);
        assert_eq!(fs::read(&current_path).unwrap(), current_bytes);
    }

    #[cfg(not(windows))]
    #[test]
    fn release_update_from_desktop_updates_both_cli_and_desktop_binaries() {
        let temp = tempfile::tempdir().unwrap();
        let release = temp.path().join("release");
        let install = temp.path().join("install");
        fs::create_dir_all(&release).unwrap();
        fs::create_dir_all(&install).unwrap();
        fs::write(release.join(".osminiai-version"), b"2.0.0").unwrap();
        fs::write(release.join("osminiai"), b"new-cli").unwrap();
        fs::write(release.join("osminiai-desktop"), b"new-desktop").unwrap();
        fs::write(install.join("osminiai"), b"old-cli").unwrap();
        fs::write(install.join("osminiai-desktop"), b"old-desktop").unwrap();

        install_unix_release(&release.join("osminiai"), &install.join("osminiai-desktop"))
            .unwrap();
        assert_eq!(fs::read(install.join("osminiai")).unwrap(), b"new-cli");
        assert_eq!(
            fs::read(install.join("osminiai-desktop")).unwrap(),
            b"new-desktop"
        );
        assert!(!install.join(".osminiai-version").exists());
    }

    #[cfg(unix)]
    #[test]
    fn relaunch_exe_path_uses_managed_current_symlink() {
        let temp = tempfile::tempdir().unwrap();
        let v1 = temp.path().join("versions/1.9.18");
        let v2 = temp.path().join("versions/1.9.19");
        fs::create_dir_all(&v1).unwrap();
        fs::create_dir_all(&v2).unwrap();
        fs::write(v1.join(".osminiai-version"), "1.9.18").unwrap();
        fs::write(v1.join("osminiai-desktop"), b"v1").unwrap();
        fs::write(v2.join(".osminiai-version"), "1.9.19").unwrap();
        fs::write(v2.join("osminiai-desktop"), b"v2").unwrap();
        let current = temp.path().join("current");
        std::os::unix::fs::symlink(&v2, &current).unwrap();

        assert_eq!(
            relaunch_exe_path(&v1.join("osminiai-desktop")),
            current.join("osminiai-desktop")
        );
    }

    #[test]
    fn desktop_bundle_repair_detection_targets_graphical_linux_missing_desktop_binary() {
        let dir = tempdir().unwrap();
        let cli = dir.path().join("osminiai");
        fs::write(&cli, b"cli").unwrap();
        assert!(needs_desktop_bundle_repair(true, &cli, true));
        assert!(!needs_desktop_bundle_repair(true, &cli, false));
        assert!(!needs_desktop_bundle_repair(false, &cli, true));

        let desktop = dir.path().join(crate::desktop::DESKTOP_EXE_NAME);
        fs::write(&desktop, b"gui").unwrap();
        assert!(!needs_desktop_bundle_repair(true, &cli, true));
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn upgrade_1_9_17_to_1_9_18_unmanaged_repairs_missing_desktop_binary() {
        use axum::{routing::get, Router};
        use std::os::unix::fs::PermissionsExt;

        let dir = tempdir().unwrap();
        let version = current_version();
        let asset_name = platform_asset_name(version).unwrap();
        let archive_path = dir.path().join(&asset_name);
        {
            let file = File::create(&archive_path).unwrap();
            let enc = flate2::write::GzEncoder::new(file, flate2::Compression::default());
            let mut tar = tar::Builder::new(enc);
            let top = format!("osminiai-v{version}-linux");
            for (rel, data) in [
                ("osminiai", b"cli-1.9.18".as_slice()),
                ("osminiai-desktop", b"desktop-1.9.18".as_slice()),
            ] {
                let mut h = tar::Header::new_gnu();
                h.set_size(data.len() as u64);
                h.set_mode(0o755);
                h.set_cksum();
                tar.append_data(&mut h, format!("{top}/{rel}"), Cursor::new(data))
                    .unwrap();
            }
            tar.finish().unwrap();
        }
        let archive_bytes = fs::read(&archive_path).unwrap();
        let digest = sha256_hex(&archive_bytes);
        let sums_body = format!("{digest}  {asset_name}\n");

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base_url = format!("http://{addr}");
        let release_json = json!({
            "tag_name": format!("v{version}"),
            "assets": [
                {
                    "name": asset_name,
                    "browser_download_url": format!("{base_url}/archive"),
                },
                {
                    "name": "SHA256SUMS.txt",
                    "browser_download_url": format!("{base_url}/SHA256SUMS.txt"),
                },
            ]
        });
        let app = Router::new()
            .route(
                "/latest",
                get({
                    let body = release_json.clone();
                    move || {
                        let body = body.clone();
                        async move { axum::Json(body) }
                    }
                }),
            )
            .route(
                "/SHA256SUMS.txt",
                get({
                    let body = sums_body.clone();
                    move || {
                        let body = body.clone();
                        async move { body }
                    }
                }),
            )
            .route(
                "/archive",
                get({
                    let body = archive_bytes.clone();
                    move || {
                        let body = body.clone();
                        async move { body }
                    }
                }),
            );
        let server_task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let api_url = format!("{base_url}/latest");
        let home = dir.path().join("home");
        let hub = UpdateHub::new(home, false);

        // 1. Unmanaged 1.9.17 -> 1.9.18 install where 1.9.17 only replaced `osminiai`
        //    and left no `osminiai-desktop` beside it. On a graphical desktop, `osminiai update --yes`
        //    (force = false, has_display = true) detects the missing desktop binary and installs it.
        let install_dir = dir.path().join("unmanaged-install");
        fs::create_dir_all(&install_dir).unwrap();
        let cli_path = install_dir.join("osminiai");
        fs::write(&cli_path, b"cli-1.9.18").unwrap();
        fs::set_permissions(&cli_path, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(crate::desktop::desktop_exe_beside(&cli_path).is_none());

        let status = hub
            .install_from_api_for_target(&api_url, &cli_path, false, true)
            .await
            .unwrap();
        assert_eq!(status.phase, UpdatePhase::UpToDate);
        assert!(
            status.message.contains("desktop components installed"),
            "{}",
            status.message
        );
        let desktop_path = crate::desktop::desktop_exe_beside(&cli_path)
            .expect("osminiai-desktop must be installed beside osminiai after repair");
        assert_eq!(fs::read(&desktop_path).unwrap(), b"desktop-1.9.18");
        assert_eq!(
            fs::metadata(&desktop_path).unwrap().permissions().mode() & 0o111,
            0o111
        );

        // 2. Headless server (has_display = false): normal update stays UpToDate without
        //    re-downloading, while `--force` (force = true) re-fetches and installs `osminiai-desktop`.
        fs::remove_file(&desktop_path).unwrap();
        let headless_status = hub
            .install_from_api_for_target(&api_url, &cli_path, false, false)
            .await
            .unwrap();
        assert_eq!(headless_status.phase, UpdatePhase::UpToDate);
        assert!(crate::desktop::desktop_exe_beside(&cli_path).is_none());

        let forced_status = hub
            .install_from_api_for_target(&api_url, &cli_path, true, false)
            .await
            .unwrap();
        assert_eq!(forced_status.phase, UpdatePhase::UpToDate);
        assert!(forced_status.message.contains("reinstalled"), "{}", forced_status.message);
        let repaired_desktop = crate::desktop::desktop_exe_beside(&cli_path)
            .expect("--force must install osminiai-desktop even on headless hosts");
        assert_eq!(fs::read(&repaired_desktop).unwrap(), b"desktop-1.9.18");
        assert_eq!(
            fs::metadata(&repaired_desktop).unwrap().permissions().mode() & 0o111,
            0o111
        );

        server_task.abort();
    }
}
