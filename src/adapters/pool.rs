use crate::adapters::browser::{
    interactive_args_for, BrowserLaunchOpts, Viewport, DEFAULT_BROWSER_IDLE_MS,
};
use crate::adapters::cdp::{self, CdpClient};
use crate::adapters::live_tabs::{LiveTabRecord, LiveTabTable, LIVE_TAB_IDLE_MS, MAX_LIVE_TABS};
use crate::adapters::profile::{self, ProfileLease};
use crate::adapters::stage::StageDir;
use crate::error::{OsMiniError, Result};
use parking_lot::Mutex as SyncMutex;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::process::Child;
use tokio::sync::Mutex;
use tokio::time::Instant;

pub struct BrowserPool {
    login: Option<String>,
    profiles: SyncMutex<HashMap<String, Arc<BrowserPool>>>,
    enabled: AtomicBool,
    idle_ms: AtomicU64,
    home: SyncMutex<PathBuf>,
    inner: Mutex<PoolInner>,
    watcher_started: AtomicBool,
}

struct IdleTab {
    target_id: String,
    page_ws: String,
    page: Option<CdpClient>,
    reset_cancel: Option<tokio::sync::oneshot::Sender<()>>,
    reset_task: Option<tokio::task::JoinHandle<Option<CdpClient>>>,
}

impl IdleTab {
    fn abort(self) {
        if let Some(handle) = self.reset_task {
            handle.abort();
        }
    }
}

#[derive(Debug, Clone)]
pub struct BackgroundTelemetry {
    pub home: PathBuf,
    pub url: String,
    pub elapsed_ms: u64,
}

struct LiveCheckout {
    name: String,
    target_id: String,
    page_ws: String,
    url: String,
    reused: bool,
    page: Option<CdpClient>,
}

struct PoolInner {
    child: Option<Child>,
    stage: Option<StageDir>,
    profile_lease: Option<ProfileLease>,
    profile: Option<PathBuf>,
    port: Option<u16>,
    binary: Option<PathBuf>,
    gpu: bool,
    launch_key: BrowserLaunchOpts,
    last_used: Instant,
    launches: u64,
    extra_creates: u64,
    browser: Option<CdpClient>,
    browser_ws: Option<String>,
    idle_tab: Option<IdleTab>,
    busy_tabs: u32,
    launch: BrowserLaunchOpts,
    viewport: Viewport,
    timeout_ms: u64,
    live_tabs: LiveTabTable,
    live_tab_clients: HashMap<String, CdpClient>,
}

#[derive(Debug, Clone, Default)]
pub struct TabCheckout {
    pub name: Option<String>,
    pub url: Option<String>,
    pub reuse_tab: bool,
    /// True when the caller explicitly passed a launch override (e.g. --gpu),
    /// false when launch settings came from --auto.
    pub explicit_launch_override: bool,
}

pub struct WarmTab {
    pub port: u16,
    pub profile: PathBuf,
    pub target_id: String,
    pub page_ws: String,
    pub reused: bool,
    pub extra: bool,
    pub launches: u64,
    pub live: bool,
    pub live_name: Option<String>,
    pub reused_live: bool,
    pub current_url: String,
    pub page: Option<CdpClient>,
}

impl Default for BrowserPool {
    fn default() -> Self {
        Self::new()
    }
}

impl BrowserPool {
    pub fn new() -> Self {
        Self {
            login: None,
            profiles: SyncMutex::new(HashMap::new()),
            enabled: AtomicBool::new(false),
            idle_ms: AtomicU64::new(DEFAULT_BROWSER_IDLE_MS),
            home: SyncMutex::new(PathBuf::new()),
            inner: Mutex::new(PoolInner {
                child: None,
                stage: None,
                profile_lease: None,
                profile: None,
                port: None,
                binary: None,
                gpu: false,
                launch_key: BrowserLaunchOpts::default(),
                last_used: Instant::now(),
                launches: 0,
                extra_creates: 0,
                browser: None,
                browser_ws: None,
                idle_tab: None,
                busy_tabs: 0,
                launch: BrowserLaunchOpts::default(),
                viewport: Viewport::default(),
                timeout_ms: 15_000,
                live_tabs: LiveTabTable::new(),
                live_tab_clients: HashMap::new(),
            }),
            watcher_started: AtomicBool::new(false),
        }
    }

    pub(crate) fn for_login(&self, session: &str) -> Arc<Self> {
        let mut profiles = self.profiles.lock();
        let pool = profiles.entry(session.into()).or_insert_with(|| {
            let mut pool = Self::new();
            pool.login = Some(session.into());
            pool.set_home(self.home_dir());
            Arc::new(pool)
        });
        if self.is_enabled() {
            pool.set_idle_ms(self.idle_ms());
            pool.enable();
            pool.start_idle_watcher();
        }
        pool.clone()
    }

    pub(super) fn acquire_profile(&self, launch: &BrowserLaunchOpts) -> Result<ProfileLease> {
        if let Some(session) = self.login.as_deref().filter(|_| !launch.fresh_profile) {
            return profile::login_profile(&self.home_dir(), session);
        }
        profile::acquire_profile(&self.home_dir(), launch)
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::SeqCst)
    }

    pub fn idle_ms(&self) -> u64 {
        self.idle_ms.load(Ordering::SeqCst)
    }

    pub fn set_idle_ms(&self, idle_ms: u64) {
        self.idle_ms.store(idle_ms.max(1), Ordering::SeqCst);
    }

    pub fn enable(&self) {
        self.enabled.store(true, Ordering::SeqCst);
    }

    pub fn set_home(&self, home: PathBuf) {
        *self.home.lock() = home;
    }

    fn home_dir(&self) -> PathBuf {
        let home = self.home.lock().clone();
        if home.as_os_str().is_empty() {
            std::env::temp_dir().join("osminiai-browser-home")
        } else {
            home
        }
    }

    pub fn start_idle_watcher(self: &Arc<Self>) {
        if self
            .watcher_started
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }
        let weak = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_millis(250)).await;
                let Some(pool) = weak.upgrade() else { break };
                if !pool.is_enabled() {
                    continue;
                }
                let idle_ms = pool.idle_ms();
                let mut inner = pool.inner.lock().await;
                if inner.child.is_none() {
                    continue;
                }
                pool.cleanup_live_tabs_locked(&mut inner).await;
                if inner.busy_tabs == 0
                    && inner.live_tabs.is_empty()
                    && inner.last_used.elapsed() >= Duration::from_millis(idle_ms)
                {
                    pool.shutdown_locked(&mut inner).await;
                }
            }
        });
    }

    pub async fn acquire_tab(
        &self,
        binary: &Path,
        launch: BrowserLaunchOpts,
        viewport: Viewport,
        timeout_ms: u64,
    ) -> Result<WarmTab> {
        let mut inner = self.inner.lock().await;
        inner.launch = launch.clone();
        inner.viewport = viewport;
        inner.timeout_ms = timeout_ms;
        let reused_process = self
            .ensure_browser_locked(&mut inner, binary, launch, viewport, timeout_ms)
            .await?;
        self.checkout_tab_locked(&mut inner, reused_process, TabCheckout::default())
            .await
    }

    fn matching_live_tab_locked(&self, inner: &PoolInner, checkout: &TabCheckout) -> bool {
        if let Some(name) = checkout.name.as_deref().filter(|n| !n.is_empty()) {
            if inner.live_tabs.get(name).is_some() {
                return true;
            }
        }
        if checkout.reuse_tab {
            if let Some(url) = checkout.url.as_deref() {
                if inner.live_tabs.find_by_url(url).is_some() {
                    return true;
                }
            } else if inner.live_tabs.mru_idle_name().is_some() {
                return true;
            }
        }
        false
    }

    /// If the requested live tab already exists in the currently running browser pool,
    /// return that pool's binary and launch options so --auto does not restart Chrome
    /// and orphan the live page mid-session.
    pub async fn live_tab_launch_state(
        &self,
        checkout: &TabCheckout,
    ) -> Option<(PathBuf, BrowserLaunchOpts)> {
        let mut inner = self.inner.lock().await;
        if !self.process_alive(&mut inner).await {
            return None;
        }
        if !self.matching_live_tab_locked(&inner, checkout) {
            return None;
        }
        inner
            .binary
            .clone()
            .map(|binary| (binary, inner.launch_key.clone()))
    }

    pub async fn acquire_tab_for(
        &self,
        binary: &Path,
        launch: BrowserLaunchOpts,
        viewport: Viewport,
        timeout_ms: u64,
        checkout: TabCheckout,
    ) -> Result<WarmTab> {
        let mut inner = self.inner.lock().await;
        inner.viewport = viewport;
        inner.timeout_ms = timeout_ms;
        if inner.launch_key.chrome_args != launch.chrome_args
            && !inner.live_tabs.is_empty()
            && self.process_alive(&mut inner).await
        {
            return Err(OsMiniError::Invalid("Chrome flags differ from the running browser. Close live tabs or the browser first.".into()));
        }
        // Keep an already-open live tab on its existing browser pool when --auto
        // changes launch options (e.g. WARP -> GPU) mid-session.
        if !checkout.explicit_launch_override
            && self.matching_live_tab_locked(&inner, &checkout)
            && self.process_alive(&mut inner).await
            && self.browser_healthy(&mut inner).await
        {
            inner.last_used = Instant::now();
            return self.checkout_tab_locked(&mut inner, true, checkout).await;
        }
        inner.launch = launch.clone();
        let reused_process = self
            .ensure_browser_locked(&mut inner, binary, launch, viewport, timeout_ms)
            .await?;
        self.checkout_tab_locked(&mut inner, reused_process, checkout)
            .await
    }

    pub async fn recover_tab(&self) -> Result<WarmTab> {
        let mut inner = self.inner.lock().await;
        let binary = inner
            .binary
            .clone()
            .ok_or_else(|| OsMiniError::Other("warm browser is not running".into()))?;
        let launch = inner.launch.clone();
        let viewport = inner.viewport;
        let timeout_ms = inner.timeout_ms;
        if let Some(tab) = inner.idle_tab.take() {
            tab.abort();
        }
        inner.browser = None;
        let reused = self
            .ensure_browser_locked(&mut inner, &binary, launch, viewport, timeout_ms)
            .await?;
        self.checkout_tab_locked(&mut inner, reused, TabCheckout::default())
            .await
    }

    pub async fn release(&self) {
        let mut inner = self.inner.lock().await;
        inner.last_used = Instant::now();
    }

    pub async fn release_tab(
        &self,
        target_id: Option<&str>,
        extra: bool,
        mut page: Option<CdpClient>,
    ) {
        self.release_tab_ex(target_id, extra, page.take(), None, None, None)
            .await;
    }

    pub async fn release_live_tab(
        &self,
        target_id: Option<&str>,
        extra: bool,
        page: Option<CdpClient>,
        live_name: Option<&str>,
        url: Option<&str>,
    ) {
        self.release_tab_ex(target_id, extra, page, live_name, url, None)
            .await;
    }

    pub async fn release_live_tab_with_telemetry(
        &self,
        target_id: Option<&str>,
        extra: bool,
        page: Option<CdpClient>,
        live_name: Option<&str>,
        url: Option<&str>,
        telemetry: Option<BackgroundTelemetry>,
    ) {
        self.release_tab_ex(target_id, extra, page, live_name, url, telemetry)
            .await;
    }

    async fn release_tab_ex(
        &self,
        target_id: Option<&str>,
        extra: bool,
        mut page: Option<CdpClient>,
        live_name: Option<&str>,
        url: Option<&str>,
        telemetry: Option<BackgroundTelemetry>,
    ) {
        let mut inner = self.inner.lock().await;
        // A late release must not overwrite a replacement checkout.
        if let Some(name) = live_name {
            if inner
                .live_tabs
                .get(name)
                .is_none_or(|t| Some(t.target_id.as_str()) != target_id)
            {
                return;
            }
        }
        inner.busy_tabs = inner.busy_tabs.saturating_sub(1);
        inner.last_used = Instant::now();
        let Some(target_id) = target_id.filter(|id| !id.is_empty()) else {
            return;
        };
        if let Some(name) = live_name.filter(|n| !n.is_empty()) {
            let known_from_client = page
                .as_ref()
                .map(|c| c.last_known_url().to_string())
                .filter(|u| !u.is_empty());
            let current = url
                .filter(|u| !u.is_empty())
                .map(|u| u.to_string())
                .or(known_from_client)
                .unwrap_or_default();
            let page_ws = inner
                .port
                .map(|port| cdp::page_websocket_url(port, target_id))
                .unwrap_or_default();
            inner.live_tabs.insert(LiveTabRecord {
                name: name.to_string(),
                target_id: target_id.to_string(),
                page_ws,
                url: current,
                last_used: std::time::Instant::now(),
                busy: false,
                lease: Duration::ZERO,
            });
            if let Some(client) = page.take() {
                inner.live_tab_clients.insert(name.to_string(), client);
            } else {
                inner.live_tab_clients.remove(name);
            }
            return;
        }
        if extra {
            if let Some(browser) = inner.browser.as_mut() {
                let _ = browser.close_page_target(target_id).await;
            }
            return;
        }
        let port = match inner.port {
            Some(port) => port,
            None => return,
        };
        let page_ws = cdp::page_websocket_url(port, target_id);
        // Init-script identifiers live on the page client used for the call.
        // If that client is gone, close the tab instead of reusing a dirty page.
        // Run optional telemetry + reset_warm_page() in the background so the
        // completed call returns immediately. If a back-to-back call arrives
        // while telemetry is still waiting on a busy renderer, cancel telemetry
        // immediately so the fast cross-origin blank reset proceeds right away.
        if let Some(mut client) = page.take() {
            let (cancel_tx, cancel_rx) = tokio::sync::oneshot::channel::<()>();
            let keep_login = self.login.is_some();
            let handle = tokio::spawn(async move {
                if let Some(job) = telemetry {
                    tokio::select! {
                        biased;
                        _ = cancel_rx => {}
                        res = tokio::time::timeout(
                            Duration::from_millis(150),
                            client.evaluate(crate::adapters::site_profiles::telemetry_script()),
                        ) => {
                            if let Ok(Ok(value)) = res {
                                if let Some(parsed) =
                                    crate::adapters::site_profiles::parse_telemetry(&value, job.elapsed_ms)
                                {
                                    let _ = crate::adapters::site_profiles::record_run(
                                        &job.home,
                                        &job.url,
                                        &parsed,
                                        cfg!(windows),
                                        crate::adapters::site_profiles::detect_hardware_gpu(),
                                    );
                                }
                            }
                        }
                    }
                }
                if client.reset_warm_page(keep_login).await.is_ok() {
                    Some(client)
                } else {
                    None
                }
            });
            if let Some(prev) = inner.idle_tab.take() {
                prev.abort();
            }
            inner.idle_tab = Some(IdleTab {
                target_id: target_id.to_string(),
                page_ws,
                page: None,
                reset_cancel: Some(cancel_tx),
                reset_task: Some(handle),
            });
        } else {
            if let Some(browser) = inner.browser.as_mut() {
                let _ = browser.close_page_target(target_id).await;
            }
            if let Some(prev) = inner.idle_tab.take() {
                prev.abort();
            }
        }
    }

    pub(crate) async fn shutdown_logins(&self, session: Option<&str>) {
        let pools: Vec<_> = self.profiles.lock().iter()
            .filter(|(id, _)| session.is_none_or(|s| s == id.as_str()))
            .map(|(_, p)| p.clone()).collect();
        for pool in pools { pool.shutdown().await; }
    }

    pub async fn shutdown(&self) {
        let mut inner = self.inner.lock().await;
        self.shutdown_locked(&mut inner).await;
    }

    pub async fn launches(&self) -> u64 {
        self.inner.lock().await.launches
    }

    pub async fn extra_tab_creates(&self) -> u64 {
        self.inner.lock().await.extra_creates
    }

    pub async fn has_idle_tab(&self) -> bool {
        self.inner.lock().await.idle_tab.is_some()
    }

    pub async fn idle_tab_id(&self) -> Option<String> {
        self.inner
            .lock()
            .await
            .idle_tab
            .as_ref()
            .map(|tab| tab.target_id.clone())
    }

    pub async fn is_running(&self) -> bool {
        let mut inner = self.inner.lock().await;
        self.process_alive(&mut inner).await
    }

    async fn process_alive(&self, inner: &mut PoolInner) -> bool {
        let Some(child) = inner.child.as_mut() else {
            return false;
        };
        match child.try_wait() {
            Ok(None) => true,
            Ok(Some(_)) | Err(_) => {
                inner.child = None;
                inner.port = None;
                inner.browser = None;
                if let Some(tab) = inner.idle_tab.take() {
                    tab.abort();
                }
                inner.busy_tabs = 0;
                inner.live_tabs.clear();
                inner.live_tab_clients.clear();
                false
            }
        }
    }

    async fn ensure_browser_locked(
        &self,
        inner: &mut PoolInner,
        binary: &Path,
        launch: BrowserLaunchOpts,
        viewport: Viewport,
        timeout_ms: u64,
    ) -> Result<bool> {
        if inner.launch_key.chrome_args != launch.chrome_args
            && !inner.live_tabs.is_empty()
            && self.process_alive(inner).await
        {
            return Err(OsMiniError::Invalid("Chrome flags differ from the running browser. Close live tabs or the browser first.".into()));
        }
        if self.process_alive(inner).await
            && inner.binary.as_deref() == Some(binary)
            && inner.gpu == launch.gpu
            && inner.launch_key.process_key() == launch.process_key()
        {
            if self.browser_healthy(inner).await {
                inner.last_used = Instant::now();
                return Ok(true);
            }
        }
        self.shutdown_locked(inner).await;
        self.launch_locked(inner, binary, launch, viewport, timeout_ms)
            .await?;
        Ok(false)
    }

    async fn browser_healthy(&self, inner: &mut PoolInner) -> bool {
        if inner.browser.is_none() {
            if let Err(_) = self.connect_browser_locked(inner).await {
                return false;
            }
        }
        if let Some(browser) = inner.browser.as_mut() {
            browser.ping().await.is_ok()
        } else {
            false
        }
    }

    async fn connect_browser_locked(&self, inner: &mut PoolInner) -> Result<()> {
        let ws = if let Some(ws) = inner.browser_ws.clone() {
            ws
        } else if let Some(port) = inner.port {
            cdp::discover_browser_ws(port).await?
        } else {
            return Err(OsMiniError::Other("warm browser has no debug port".into()));
        };
        let client = CdpClient::connect(&ws).await?;
        inner.browser_ws = Some(ws);
        inner.browser = Some(client);
        Ok(())
    }

    async fn checkout_tab_locked(
        &self,
        inner: &mut PoolInner,
        reused_process: bool,
        checkout: TabCheckout,
    ) -> Result<WarmTab> {
        let port = inner
            .port
            .ok_or_else(|| OsMiniError::Other("warm browser has no debug port".into()))?;
        let profile = inner
            .profile
            .clone()
            .ok_or_else(|| OsMiniError::Other("warm browser has no profile".into()))?;
        if let Some(live) = self.checkout_live_tab_locked(inner, &checkout).await? {
            inner.busy_tabs += 1;
            inner.last_used = Instant::now();
            return Ok(WarmTab {
                port,
                profile,
                target_id: live.target_id,
                page_ws: live.page_ws,
                reused: reused_process,
                extra: true,
                launches: inner.launches,
                live: true,
                live_name: Some(live.name),
                reused_live: live.reused,
                current_url: live.url,
                page: live.page,
            });
        }
        if inner.idle_tab.is_none() && inner.busy_tabs == 0 {
            self.adopt_or_create_idle_tab(inner).await?;
        }
        if let Some(mut tab) = inner.idle_tab.take() {
            let ready_page = if let Some(handle) = tab.reset_task.take() {
                if let Some(cancel) = tab.reset_cancel.take() {
                    let _ = cancel.send(());
                }
                match handle.await {
                    Ok(Some(client)) => Some(Some(client)),
                    _ => {
                        if let Some(browser) = inner.browser.as_mut() {
                            let _ = browser.close_page_target(&tab.target_id).await;
                        }
                        None
                    }
                }
            } else {
                Some(tab.page.take())
            };
            if let Some(page) = ready_page {
                inner.busy_tabs += 1;
                inner.last_used = Instant::now();
                return Ok(WarmTab {
                    port,
                    profile,
                    target_id: tab.target_id,
                    page_ws: tab.page_ws,
                    reused: reused_process,
                    extra: false,
                    launches: inner.launches,
                    live: false,
                    live_name: None,
                    reused_live: false,
                    current_url: String::new(),
                    page,
                });
            }
        }
        if inner.browser.is_none() {
            self.connect_browser_locked(inner).await?;
        }
        let target_id = inner
            .browser
            .as_mut()
            .ok_or_else(|| OsMiniError::Other("warm browser CDP connection missing".into()))?
            .create_page_target()
            .await?;
        inner.extra_creates += 1;
        inner.busy_tabs += 1;
        inner.last_used = Instant::now();
        Ok(WarmTab {
            port,
            profile,
            page_ws: cdp::page_websocket_url(port, &target_id),
            target_id,
            reused: reused_process,
            extra: true,
            launches: inner.launches,
            live: checkout.name.is_some() || checkout.reuse_tab,
            live_name: checkout.name.clone().or_else(|| {
                checkout
                    .url
                    .as_ref()
                    .filter(|_| checkout.reuse_tab)
                    .map(|url| format!("url:{url}"))
            }),
            reused_live: false,
            current_url: String::new(),
            page: None,
        })
    }

    async fn checkout_live_tab_locked(
        &self,
        inner: &mut PoolInner,
        checkout: &TabCheckout,
    ) -> Result<Option<LiveCheckout>> {
        let name = checkout.name.clone().or_else(|| {
            if checkout.reuse_tab {
                if let Some(url) = checkout.url.as_ref().filter(|u| !u.is_empty()) {
                    inner
                        .live_tabs
                        .find_by_url(url)
                        .map(|tab| tab.name.clone())
                        .or_else(|| Some(format!("url:{url}")))
                } else {
                    inner
                        .live_tabs
                        .mru_idle_name()
                        .or_else(|| Some("reuse".into()))
                }
            } else {
                None
            }
        });
        let Some(name) = name.filter(|n| !n.is_empty()) else {
            return Ok(None);
        };
        // Use the original caller's budget. A short second call must never
        // evict a still-running long segment. Allow time for final export.
        let lease = Duration::from_millis(inner.timeout_ms.saturating_add(5000));
        if let Some(tab) = inner.live_tabs.get(&name).cloned() {
            let expired = tab.busy && tab.last_used.elapsed() >= tab.lease;
            let missing = if let Some(browser) = inner.browser.as_mut() {
                !browser.page_targets().await?.contains(&tab.target_id)
            } else {
                false
            };
            if expired || missing {
                inner.live_tabs.remove(&name);
                inner.live_tab_clients.remove(&name);
                if tab.busy {
                    inner.busy_tabs = inner.busy_tabs.saturating_sub(1);
                }
                if !missing {
                    if let Some(browser) = inner.browser.as_mut() {
                        let _ = browser.close_page_target(&tab.target_id).await;
                    }
                }
            }
        }
        if let Some(existing) = inner.live_tabs.get(&name).cloned() {
            if existing.busy {
                return Err(OsMiniError::Other(format!(
                    "live tab '{name}' is already in use"
                )));
            }
            if let Some(tab) = inner.live_tabs.get_mut(&name) {
                tab.busy = true;
                tab.lease = lease;
                tab.last_used = std::time::Instant::now();
            }
            let cached_page = inner.live_tab_clients.remove(&name);
            return Ok(Some(LiveCheckout {
                name,
                target_id: existing.target_id,
                page_ws: existing.page_ws,
                url: existing.url,
                reused: true,
                page: cached_page,
            }));
        }
        if inner.live_tabs.len() >= MAX_LIVE_TABS {
            if let Some(evicted) = inner.live_tabs.evict_if_needed() {
                inner.live_tab_clients.remove(&evicted.name);
                if let Some(browser) = inner.browser.as_mut() {
                    let _ = browser.close_page_target(&evicted.target_id).await;
                }
            }
        }
        if inner.browser.is_none() {
            self.connect_browser_locked(inner).await?;
        }
        let target_id = inner
            .browser
            .as_mut()
            .ok_or_else(|| OsMiniError::Other("warm browser CDP connection missing".into()))?
            .create_page_target()
            .await?;
        inner.extra_creates += 1;
        let port = inner
            .port
            .ok_or_else(|| OsMiniError::Other("warm browser has no debug port".into()))?;
        let page_ws = cdp::page_websocket_url(port, &target_id);
        inner.live_tabs.insert(LiveTabRecord {
            name: name.clone(),
            target_id: target_id.clone(),
            page_ws: page_ws.clone(),
            url: String::new(),
            last_used: std::time::Instant::now(),
            busy: true,
            lease,
        });
        Ok(Some(LiveCheckout {
            name,
            target_id,
            page_ws,
            url: String::new(),
            reused: false,
            page: None,
        }))
    }

    async fn cleanup_live_tabs_locked(&self, inner: &mut PoolInner) {
        let expired = inner
            .live_tabs
            .idle_expired(Duration::from_millis(LIVE_TAB_IDLE_MS.max(self.idle_ms())));
        for name in expired {
            inner.live_tab_clients.remove(&name);
            if let Some(tab) = inner.live_tabs.remove(&name) {
                if let Some(browser) = inner.browser.as_mut() {
                    let _ = browser.close_page_target(&tab.target_id).await;
                }
            }
        }
    }

    pub async fn list_live_tabs(&self) -> Vec<crate::adapters::live_tabs::LiveTabInfo> {
        self.inner.lock().await.live_tabs.list()
    }

    /// Forget a checked-out tab whose CDP client may be desynchronized: clear
    /// the busy count and the live-tab record so the name is free right away.
    /// Returns the target to close.
    fn reap_checkout_locked(
        inner: &mut PoolInner,
        live_name: Option<&str>,
        target: Option<&str>,
    ) -> Option<String> {
        // A late release must not overwrite a replacement checkout.
        if let Some(name) = live_name {
            if inner
                .live_tabs
                .get(name)
                .is_none_or(|t| Some(t.target_id.as_str()) != target)
            {
                return None;
            }
        }
        inner.busy_tabs = inner.busy_tabs.saturating_sub(1);
        inner.last_used = Instant::now();
        let target = target.filter(|t| !t.is_empty())?;
        if let Some(name) = live_name.filter(|n| !n.is_empty()) {
            if inner
                .live_tabs
                .get(name)
                .is_some_and(|tab| tab.target_id == target)
            {
                inner.live_tabs.remove(name);
                inner.live_tab_clients.remove(name);
            }
        }
        if inner
            .idle_tab
            .as_ref()
            .is_some_and(|tab| tab.target_id == target)
        {
            if let Some(tab) = inner.idle_tab.take() {
                tab.abort();
            }
        }
        Some(target.to_string())
    }

    // Remove a cancelled or failed checkout without making the dirty target available for reuse.
    pub(super) async fn discard_tab(&self, live_name: Option<&str>, target: Option<&str>) {
        let mut inner = self.inner.lock().await;
        if let Some(target) = Self::reap_checkout_locked(&mut inner, live_name, target) {
            if let Some(browser) = inner.browser.as_mut() {
                let _ = browser.close_page_target(&target).await;
            }
        }
    }

    /// Test hook: record a checked-out (busy) live tab without a real browser.
    #[cfg(test)]
    pub(crate) async fn test_checkout_busy_live_tab(&self, name: &str, target: &str) {
        let mut inner = self.inner.lock().await;
        let lease = Duration::from_secs(60);
        inner.live_tabs.insert(LiveTabRecord {
            name: name.into(),
            target_id: target.into(),
            page_ws: String::new(),
            url: String::new(),
            last_used: std::time::Instant::now(),
            busy: true,
            lease,
        });
        inner.busy_tabs += 1;
    }

    #[cfg(test)]
    pub(crate) async fn test_live_tab_busy(&self, name: &str) -> (Option<bool>, u32) {
        let inner = self.inner.lock().await;
        (inner.live_tabs.get(name).map(|t| t.busy), inner.busy_tabs)
    }

    /// Drop-guard path for a checkout whose future was cancelled before it could
    /// release the tab. Clears busy state synchronously when the pool lock is
    /// free (so the very next call with the same tab name succeeds), otherwise
    /// in a spawned task. Closing the Chrome target always happens in the background.
    pub(super) fn abandon_checkout(
        self: &Arc<Self>,
        live_name: Option<String>,
        target: Option<String>,
    ) {
        let handle = tokio::runtime::Handle::try_current().ok();
        if let Ok(mut inner) = self.inner.try_lock() {
            let close = Self::reap_checkout_locked(&mut inner, live_name.as_deref(), target.as_deref());
            drop(inner);
            if let (Some(target), Some(handle)) = (close, handle) {
                let pool = self.clone();
                handle.spawn(async move {
                    let mut inner = pool.inner.lock().await;
                    if let Some(browser) = inner.browser.as_mut() {
                        let _ = browser.close_page_target(&target).await;
                    }
                });
            }
        } else if let Some(handle) = handle {
            let pool = self.clone();
            handle.spawn(async move {
                pool.discard_tab(live_name.as_deref(), target.as_deref()).await;
            });
        }
    }

    pub async fn close_live_tab(&self, name: &str) -> Result<bool> {
        let mut inner = self.inner.lock().await;
        let Some(tab) = inner.live_tabs.remove(name) else {
            return Ok(false);
        };
        if tab.busy {
            inner.live_tabs.insert(tab);
            return Err(OsMiniError::Other(format!("live tab '{name}' is busy")));
        }
        inner.live_tab_clients.remove(name);
        if let Some(browser) = inner.browser.as_mut() {
            let _ = browser.close_page_target(&tab.target_id).await;
        }
        inner.last_used = Instant::now();
        Ok(true)
    }

    async fn adopt_or_create_idle_tab(&self, inner: &mut PoolInner) -> Result<()> {
        if inner.browser.is_none() {
            self.connect_browser_locked(inner).await?;
        }
        let port = inner
            .port
            .ok_or_else(|| OsMiniError::Other("warm browser has no debug port".into()))?;
        let ids = inner
            .browser
            .as_mut()
            .ok_or_else(|| OsMiniError::Other("warm browser CDP connection missing".into()))?
            .page_targets()
            .await
            .unwrap_or_default();
        let target_id = if let Some(id) = ids.into_iter().next() {
            id
        } else {
            inner
                .browser
                .as_mut()
                .ok_or_else(|| OsMiniError::Other("warm browser CDP connection missing".into()))?
                .create_page_target()
                .await?
        };
        inner.idle_tab = Some(IdleTab {
            page_ws: cdp::page_websocket_url(port, &target_id),
            target_id,
            page: None,
            reset_cancel: None,
            reset_task: None,
        });
        Ok(())
    }

    async fn launch_locked(
        &self,
        inner: &mut PoolInner,
        binary: &Path,
        launch: BrowserLaunchOpts,
        viewport: Viewport,
        timeout_ms: u64,
    ) -> Result<()> {
        let lease = self.acquire_profile(&launch)?;
        let profile = lease.dir.clone();
        // Use a short temporary directory for cwd/TMPDIR so Chromium's Unix
        // SingletonSocket path stays well below the 108-byte sun_path limit
        // even when --home is a long path.
        let stage = StageDir::create_short()?;
        let args = interactive_args_for(
            &profile,
            &launch,
            viewport,
            profile::is_headless_shell_binary(binary),
        );
        let vk_icd = crate::adapters::vrooom::browser_vk_icd_manifest(&launch);
        let mut child =
            crate::adapters::spawn_browser_daemon(binary, &args, &stage.path, vk_icd.as_deref())?;
        let ready =
            match crate::adapters::wait_for_browser_ready(&mut child, &profile, timeout_ms).await {
                Ok(ready) => ready,
                Err(err) => {
                    crate::adapters::kill_process_tree(&mut child).await;
                    let _ = child.wait().await;
                    drop(stage);
                    drop(lease);
                    return Err(err);
                }
            };
        inner.child = Some(child);
        inner.stage = Some(stage);
        inner.profile_lease = Some(lease);
        inner.profile = Some(profile);
        inner.port = Some(ready.port);
        inner.browser_ws = ready.browser_ws;
        inner.binary = Some(binary.to_path_buf());
        inner.gpu = launch.gpu;
        inner.launch_key = launch.clone();
        inner.last_used = Instant::now();
        inner.launches += 1;
        inner.browser = None;
        inner.idle_tab = None;
        inner.busy_tabs = 0;
        inner.live_tabs.clear();
        inner.live_tab_clients.clear();
        self.connect_browser_locked(inner).await?;
        self.adopt_or_create_idle_tab(inner).await?;
        Ok(())
    }

    async fn shutdown_locked(&self, inner: &mut PoolInner) {
        inner.browser = None;
        inner.browser_ws = None;
        if let Some(tab) = inner.idle_tab.take() {
            tab.abort();
        }
        inner.busy_tabs = 0;
        inner.live_tabs.clear();
        inner.live_tab_clients.clear();
        if let Some(mut child) = inner.child.take() {
            if self.login.is_some() {
                if let Some(port) = inner.port { super::login::close(&mut child, port).await; }
            }
            if child.try_wait().ok().flatten().is_none() {
                crate::adapters::kill_process_tree(&mut child).await;
            }
            let _ = child.wait().await;
        }
        // Dropping the lease releases the lock. Persistent profiles stay on
        // disk so ShaderCache / Code Cache survive the next warm launch.
        inner.profile_lease.take();
        inner.stage.take();
        inner.profile = None;
        inner.port = None;
        inner.binary = None;
    }
}

impl Drop for BrowserPool {
    fn drop(&mut self) {
        if let Ok(mut inner) = self.inner.try_lock() {
            if let Some(tab) = inner.idle_tab.take() {
                tab.abort();
            }
            if let Some(child) = inner.child.as_mut() {
                let _ = child.start_kill();
            }
            inner.profile_lease.take();
            inner.stage.take();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn assert_busy_tab_reaped(pool: &Arc<BrowserPool>, name: &str) {
        let mut inner = pool.inner.lock().await;
        assert_eq!(inner.busy_tabs, 0, "busy count cleared");
        assert!(
            inner.live_tabs.get(name).is_none_or(|tab| !tab.busy),
            "tab '{name}' must not stay busy"
        );
        // Re-inserting an idle record must check out without "already in use".
        inner.live_tabs.insert(LiveTabRecord {
            name: name.into(),
            target_id: "fresh".into(),
            page_ws: String::new(),
            url: String::new(),
            last_used: std::time::Instant::now(),
            busy: false,
            lease: Duration::ZERO,
        });
        let checkout = TabCheckout {
            name: Some(name.into()),
            ..Default::default()
        };
        let live = pool
            .checkout_live_tab_locked(&mut inner, &checkout)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(live.target_id, "fresh");
    }

    #[tokio::test]
    async fn busy_live_tab_is_released_after_timeout_error_or_cancel() {
        // Error/timeout path: discard_tab frees the name at once.
        let pool = Arc::new(BrowserPool::new());
        pool.test_checkout_busy_live_tab("qa", "t1").await;
        {
            let mut inner = pool.inner.lock().await;
            let checkout = TabCheckout {
                name: Some("qa".into()),
                ..Default::default()
            };
            let err = pool
                .checkout_live_tab_locked(&mut inner, &checkout)
                .await
                .err()
                .unwrap();
            assert!(err.to_string().contains("already in use"));
        }
        pool.discard_tab(Some("qa"), Some("t1")).await;
        assert_busy_tab_reaped(&pool, "qa").await;

        // Cancellation path (drop guard): synchronous reap when the lock is free.
        let pool = Arc::new(BrowserPool::new());
        pool.test_checkout_busy_live_tab("qa", "t2").await;
        pool.abandon_checkout(Some("qa".into()), Some("t2".into()));
        assert_busy_tab_reaped(&pool, "qa").await;

        // Cancellation while the pool lock is held: reaped by a spawned task.
        let pool = Arc::new(BrowserPool::new());
        pool.test_checkout_busy_live_tab("qa", "t3").await;
        {
            let _held = pool.inner.lock().await;
            pool.abandon_checkout(Some("qa".into()), Some("t3".into()));
        }
        for _ in 0..50 {
            if pool.inner.lock().await.busy_tabs == 0 {
                break;
            }
            tokio::task::yield_now().await;
        }
        assert_busy_tab_reaped(&pool, "qa").await;

        // A reaped name whose record was replaced by a newer tab is left alone.
        let pool = Arc::new(BrowserPool::new());
        pool.test_checkout_busy_live_tab("qa", "new").await;
        pool.discard_tab(Some("qa"), Some("old")).await;
        assert!(pool.inner.lock().await.live_tabs.get("qa").is_some());
    }

    #[test]
    fn pool_starts_disabled_with_default_idle() {
        let pool = BrowserPool::new();
        assert!(!pool.is_enabled());
        assert_eq!(pool.idle_ms(), DEFAULT_BROWSER_IDLE_MS);
        pool.set_idle_ms(250);
        assert_eq!(pool.idle_ms(), 250);
        pool.enable();
        assert!(pool.is_enabled());
    }

    #[tokio::test]
    async fn warm_pool_reuses_idle_tab_and_recovers_after_shutdown() {
        let Some(chrome) = which_browser() else {
            eprintln!("skipping warm pool reuse test: no browser on PATH");
            return;
        };
        let pool = BrowserPool::new();
        pool.enable();
        let launch = BrowserLaunchOpts::default();
        let viewport = Viewport::default();
        let first = pool
            .acquire_tab(&chrome, launch.clone(), viewport, 15_000)
            .await
            .unwrap();
        assert!(!first.target_id.is_empty());
        assert!(!first.extra);
        let first_page = CdpClient::connect(&first.page_ws).await.unwrap();
        pool.release_tab(Some(&first.target_id), first.extra, Some(first_page))
            .await;
        assert!(pool.has_idle_tab().await);
        let idle_id = pool.idle_tab_id().await;
        assert_eq!(idle_id.as_deref(), Some(first.target_id.as_str()));

        let second = pool
            .acquire_tab(&chrome, launch.clone(), viewport, 15_000)
            .await
            .unwrap();
        assert!(second.reused);
        assert_eq!(second.target_id, first.target_id);
        assert_eq!(pool.launches().await, 1);
        assert_eq!(pool.extra_tab_creates().await, 0);
        let second_page = CdpClient::connect(&second.page_ws).await.unwrap();
        pool.release_tab(Some(&second.target_id), second.extra, Some(second_page))
            .await;

        pool.shutdown().await;
        assert!(!pool.is_running().await);
        let recovered = pool
            .acquire_tab(&chrome, launch.clone(), viewport, 15_000)
            .await
            .unwrap();
        assert!(!recovered.reused);
        assert_eq!(pool.launches().await, 2);
        let recovered_page = CdpClient::connect(&recovered.page_ws).await.unwrap();
        pool.release_tab(
            Some(&recovered.target_id),
            recovered.extra,
            Some(recovered_page),
        )
        .await;
        pool.shutdown().await;
    }

    #[tokio::test]
    async fn expired_checkout_is_removed_even_when_reconnect_fails() {
        let pool = BrowserPool::new();
        pool.test_checkout_busy_live_tab("probe", "old").await;
        let mut inner = pool.inner.lock().await;
        inner.live_tabs.get_mut("probe").unwrap().lease = Duration::ZERO;
        let checkout = TabCheckout {
            name: Some("probe".into()),
            ..Default::default()
        };
        assert!(pool
            .checkout_live_tab_locked(&mut inner, &checkout)
            .await
            .is_err());
        assert!(inner.live_tabs.get("probe").is_none());
        assert_eq!(inner.busy_tabs, 0);
        drop(inner);
        pool.test_checkout_busy_live_tab("probe", "replacement")
            .await;
        pool.discard_tab(Some("probe"), Some("old")).await;
        assert_eq!(pool.test_live_tab_busy("probe").await, (Some(true), 1));
    }

    #[tokio::test]
    async fn expired_and_closed_targets_can_be_reclaimed() {
        let Some(chrome) = which_browser() else {
            return;
        };
        let pool = BrowserPool::new();
        pool.enable();
        let checkout = TabCheckout {
            name: Some("probe".into()),
            ..Default::default()
        };
        let acquire = || {
            pool.acquire_tab_for(
                &chrome,
                BrowserLaunchOpts::default(),
                Viewport::default(),
                90000,
                checkout.clone(),
            )
        };
        let first = acquire().await.unwrap();
        assert!(acquire().await.is_err());
        pool.inner
            .lock()
            .await
            .live_tabs
            .get_mut("probe")
            .unwrap()
            .lease = Duration::ZERO;
        let second = acquire().await.unwrap();
        assert_ne!(first.target_id, second.target_id);
        pool.discard_tab(Some("probe"), Some(&first.target_id))
            .await;
        assert_eq!(pool.test_live_tab_busy("probe").await, (Some(true), 1));
        pool.inner
            .lock()
            .await
            .browser
            .as_mut()
            .unwrap()
            .close_page_target(&second.target_id)
            .await
            .unwrap();
        for _ in 0..40 {
            let still_present = pool
                .inner
                .lock()
                .await
                .browser
                .as_mut()
                .unwrap()
                .page_targets()
                .await
                .unwrap()
                .contains(&second.target_id);
            if !still_present {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let third = acquire().await.unwrap();
        assert_ne!(second.target_id, third.target_id);
        pool.shutdown().await;
    }

    #[tokio::test]
    async fn live_tab_stays_on_existing_pool_when_auto_flips_gpu() {
        let Some(chrome) = which_browser() else {
            return;
        };
        let pool = BrowserPool::new();
        pool.enable();
        let viewport = Viewport::default();
        let checkout = TabCheckout {
            name: Some("sweatsuit".into()),
            url: Some("https://example.com".into()),
            reuse_tab: false,
            explicit_launch_override: false,
        };
        let first_launch = BrowserLaunchOpts {
            gpu: false,
            ..BrowserLaunchOpts::default()
        };
        let first = pool
            .acquire_tab_for(&chrome, first_launch, viewport, 15_000, checkout.clone())
            .await
            .unwrap();
        assert!(!first.reused_live);
        assert_eq!(pool.launches().await, 1);
        let first_page = CdpClient::connect(&first.page_ws).await.unwrap();
        pool.release_live_tab(
            Some(&first.target_id),
            first.extra,
            Some(first_page),
            Some("sweatsuit"),
            Some("https://example.com"),
        )
        .await;

        // A matching tab must never bypass a change in frame pacing.
        let uncapped = BrowserLaunchOpts::from_args(&serde_json::json!({"uncapped_fps": true}))
            .unwrap();
        let mismatch = pool
            .acquire_tab_for(&chrome, uncapped, viewport, 15_000, checkout.clone())
            .await;
        assert!(matches!(mismatch, Err(OsMiniError::Invalid(msg)) if msg.contains("Chrome flags")));

        // Simulate --auto switching prefer_gpu=true after shot 1.
        assert!(pool.live_tab_launch_state(&checkout).await.is_some());
        let auto_gpu_launch = BrowserLaunchOpts {
            gpu: true,
            ..BrowserLaunchOpts::default()
        };
        let second = pool
            .acquire_tab_for(&chrome, auto_gpu_launch, viewport, 15_000, checkout)
            .await
            .unwrap();
        assert!(second.reused);
        assert!(second.reused_live);
        assert_eq!(second.target_id, first.target_id);
        assert_eq!(pool.launches().await, 1);
        let second_page = CdpClient::connect(&second.page_ws).await.unwrap();
        pool.release_live_tab(
            Some(&second.target_id),
            second.extra,
            Some(second_page),
            Some("sweatsuit"),
            Some("https://example.com"),
        )
        .await;
        // --reuse-tab without a navigate URL should reuse the MRU idle live tab.
        let reuse_without_url = TabCheckout {
            name: None,
            url: None,
            reuse_tab: true,
            explicit_launch_override: false,
        };
        let third = pool
            .acquire_tab_for(
                &chrome,
                BrowserLaunchOpts::default(),
                viewport,
                15_000,
                reuse_without_url,
            )
            .await
            .unwrap();
        assert!(third.reused_live);
        assert_eq!(third.target_id, first.target_id);
        assert!(third.page.is_some(), "cached CdpClient should be reused");
        pool.release_live_tab(
            Some(&third.target_id),
            third.extra,
            third.page,
            third.live_name.as_deref(),
            Some(&third.current_url),
        )
        .await;
        pool.shutdown().await;
    }

    #[tokio::test]
    async fn warm_pool_handles_long_home_path_for_unix_sockets() {
        let Some(chrome) = which_browser() else {
            return;
        };
        let base = tempfile::tempdir().unwrap();
        let long_home = base
            .path()
            .join("a_very_long_directory_name_to_exceed_unix_socket_limits_easily")
            .join("nested_home_dir");
        std::fs::create_dir_all(&long_home).unwrap();
        let pool = BrowserPool::new();
        pool.set_home(long_home);
        pool.enable();
        let tab = pool
            .acquire_tab(&chrome, BrowserLaunchOpts::default(), Viewport::default(), 15_000)
            .await
            .unwrap();
        assert!(!tab.target_id.is_empty());
        pool.release_tab(Some(&tab.target_id), tab.extra, tab.page)
            .await;
        pool.shutdown().await;
    }

    fn which_browser() -> Option<PathBuf> {
        for name in [
            "google-chrome",
            "google-chrome-stable",
            "chromium",
            "chromium-browser",
            "chrome",
            "msedge",
        ] {
            if let Ok(path) = which(name) {
                return Some(path);
            }
        }
        None
    }

    fn which(name: &str) -> std::io::Result<PathBuf> {
        let path = std::env::var_os("PATH").unwrap_or_default();
        for dir in std::env::split_paths(&path) {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Ok(candidate);
            }
            #[cfg(windows)]
            {
                let exe = dir.join(format!("{name}.exe"));
                if exe.is_file() {
                    return Ok(exe);
                }
            }
        }
        Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "not found",
        ))
    }
}

impl BrowserPool {
    /// Watch screen: take a small picture of a browser tab that is still open,
    /// without navigating or changing it. Returns the JPEG and the tab URL.
    pub async fn watch_capture(&self, tab: Option<&str>) -> Option<(Vec<u8>, String)> {
        let (page_ws, url) = {
            let inner = self.inner.lock().await;
            let live = match tab {
                Some(name) => inner.live_tabs.get(name),
                None => None,
            };
            if let Some(live) = live {
                (live.page_ws.clone(), live.url.clone())
            } else {
                return None;
            }
        };
        if page_ws.is_empty() {
            return None;
        }
        let mut client = tokio::time::timeout(
            std::time::Duration::from_secs(3),
            crate::adapters::cdp::CdpClient::connect(&page_ws),
        )
        .await
        .ok()?
        .ok()?;
        let bytes = tokio::time::timeout(
            std::time::Duration::from_secs(3),
            client.capture_jpeg(55),
        )
        .await
        .ok()?
        .ok()?;
        Some((bytes, url))
    }
}
