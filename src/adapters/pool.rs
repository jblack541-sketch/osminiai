use crate::adapters::browser::{
    interactive_args_with_viewport, BrowserLaunchOpts, Viewport, DEFAULT_BROWSER_IDLE_MS,
};
use crate::error::{OsMiniError, Result};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::process::Child;
use tokio::sync::Mutex;
use tokio::time::Instant;

pub struct BrowserPool {
    enabled: AtomicBool,
    idle_ms: AtomicU64,
    inner: Mutex<PoolInner>,
    watcher_started: AtomicBool,
}

struct PoolInner {
    child: Option<Child>,
    profile_root: Option<PathBuf>,
    profile: Option<PathBuf>,
    port: Option<u16>,
    binary: Option<PathBuf>,
    gpu: bool,
    last_used: Instant,
    launches: u64,
}

#[derive(Debug, Clone)]
pub struct WarmBrowser {
    pub port: u16,
    pub profile: PathBuf,
    pub reused: bool,
    pub launches: u64,
}

impl Default for BrowserPool {
    fn default() -> Self {
        Self::new()
    }
}

impl BrowserPool {
    pub fn new() -> Self {
        Self {
            enabled: AtomicBool::new(false),
            idle_ms: AtomicU64::new(DEFAULT_BROWSER_IDLE_MS),
            inner: Mutex::new(PoolInner {
                child: None,
                profile_root: None,
                profile: None,
                port: None,
                binary: None,
                gpu: false,
                last_used: Instant::now(),
                launches: 0,
            }),
            watcher_started: AtomicBool::new(false),
        }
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

    pub fn start_idle_watcher(self: &Arc<Self>) {
        if self
            .watcher_started
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }
        let pool = Arc::clone(self);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_millis(250)).await;
                if !pool.is_enabled() {
                    continue;
                }
                let idle_ms = pool.idle_ms();
                let mut inner = pool.inner.lock().await;
                if inner.child.is_none() {
                    continue;
                }
                if inner.last_used.elapsed() >= Duration::from_millis(idle_ms) {
                    pool.shutdown_locked(&mut inner).await;
                }
            }
        });
    }

    pub async fn acquire(
        &self,
        binary: &Path,
        launch: BrowserLaunchOpts,
        viewport: Viewport,
        timeout_ms: u64,
    ) -> Result<WarmBrowser> {
        let mut inner = self.inner.lock().await;
        if self.process_alive(&mut inner).await
            && inner.binary.as_deref() == Some(binary)
            && inner.gpu == launch.gpu
        {
            if let (Some(port), Some(profile)) = (inner.port, inner.profile.clone()) {
                if crate::adapters::cdp::discover_browser_ws(port).await.is_ok()
                    || crate::adapters::cdp::discover_page_ws(port).await.is_ok()
                {
                    inner.last_used = Instant::now();
                    return Ok(WarmBrowser {
                        port,
                        profile,
                        reused: true,
                        launches: inner.launches,
                    });
                }
            }
        }
        self.shutdown_locked(&mut inner).await;
        self.launch_locked(&mut inner, binary, launch, viewport, timeout_ms)
            .await
    }

    pub async fn release(&self) {
        let mut inner = self.inner.lock().await;
        inner.last_used = Instant::now();
    }

    pub async fn shutdown(&self) {
        let mut inner = self.inner.lock().await;
        self.shutdown_locked(&mut inner).await;
    }

    pub async fn launches(&self) -> u64 {
        self.inner.lock().await.launches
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
                false
            }
        }
    }

    async fn launch_locked(
        &self,
        inner: &mut PoolInner,
        binary: &Path,
        launch: BrowserLaunchOpts,
        viewport: Viewport,
        timeout_ms: u64,
    ) -> Result<WarmBrowser> {
        let id = uuid::Uuid::new_v4().simple().to_string();
        let root = std::env::temp_dir().join(format!("omiw{}", &id[..10]));
        let profile = root.join("p");
        std::fs::create_dir_all(&profile)?;
        let args = interactive_args_with_viewport(&profile, launch, viewport);
        let mut child = crate::adapters::spawn_browser_daemon(binary, &args, &root)?;
        let port = match crate::adapters::cdp::wait_for_debug_port(&profile, timeout_ms.min(15_000)).await
        {
            Ok(port) => port,
            Err(err) => {
                crate::adapters::kill_process_tree(&mut child).await;
                let _ = child.wait().await;
                let _ = std::fs::remove_dir_all(&root);
                return Err(err);
            }
        };
        inner.child = Some(child);
        inner.profile_root = Some(root);
        inner.profile = Some(profile.clone());
        inner.port = Some(port);
        inner.binary = Some(binary.to_path_buf());
        inner.gpu = launch.gpu;
        inner.last_used = Instant::now();
        inner.launches += 1;
        Ok(WarmBrowser {
            port,
            profile,
            reused: false,
            launches: inner.launches,
        })
    }

    async fn shutdown_locked(&self, inner: &mut PoolInner) {
        if let Some(mut child) = inner.child.take() {
            crate::adapters::kill_process_tree(&mut child).await;
            let _ = child.wait().await;
        }
        if let Some(root) = inner.profile_root.take() {
            let _ = std::fs::remove_dir_all(root);
        }
        inner.profile = None;
        inner.port = None;
        inner.binary = None;
    }
}

impl Drop for BrowserPool {
    fn drop(&mut self) {
        if let Ok(mut inner) = self.inner.try_lock() {
            if let Some(child) = inner.child.as_mut() {
                let _ = child.start_kill();
            }
            if let Some(root) = inner.profile_root.take() {
                let _ = std::fs::remove_dir_all(root);
            }
        }
    }
}

pub async fn create_page_target(port: u16) -> Result<(String, String)> {
    let browser_ws = crate::adapters::cdp::discover_browser_ws(port).await?;
    let mut browser = crate::adapters::cdp::CdpClient::connect(&browser_ws).await?;
    let created = browser
        .call(
            "Target.createTarget",
            serde_json::json!({"url": "about:blank"}),
        )
        .await?;
    let target_id = created
        .get("targetId")
        .and_then(|v| v.as_str())
        .ok_or_else(|| OsMiniError::Other("Chrome did not create a page target".into()))?
        .to_string();
    let page_ws = crate::adapters::cdp::discover_target_ws(port, &target_id).await?;
    Ok((target_id, page_ws))
}

pub async fn close_page_target(port: u16, target_id: &str) -> Result<()> {
    let browser_ws = crate::adapters::cdp::discover_browser_ws(port).await?;
    let mut browser = crate::adapters::cdp::CdpClient::connect(&browser_ws).await?;
    let _ = browser
        .call(
            "Target.closeTarget",
            serde_json::json!({"targetId": target_id}),
        )
        .await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
