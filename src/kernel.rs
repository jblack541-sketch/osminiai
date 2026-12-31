use crate::activity::{ActivityEvent, ActivityLog};
use crate::adapters::discover::{AdapterFileConfig, AdapterPolicy};
use crate::adapters::{AdapterInfo, AdapterRegistry, AdapterRunResult};
use crate::config::{Capabilities, HttpPolicy, KernelConfig, NativePolicy};
use crate::error::{OsMiniError, Result};
use crate::http_tool::{HttpRequest, HttpResponse, HttpTool};
use crate::memory::{BusEvent, MemoryEntry, MemoryStore};
use crate::mounts::{MountTable, RoMount};
use crate::native::NativeResult;
use crate::scheduler::{Scheduler, Task, TaskStatus};
use crate::vfs::{DiffEntry, FileStat, SnapshotMeta, Vfs};
use crate::wasm::{WasmEngine, WasmResult};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::broadcast;

#[derive(Clone)]
pub struct Session {
    pub id: String,
    pub name: String,
    pub caps: Capabilities,
    pub vfs: Vfs,
}

#[derive(Clone)]
pub struct Kernel {
    inner: Arc<KernelInner>,
}

struct KernelInner {
    processes: crate::processes::Processes,
    config: KernelConfig,
    sessions: RwLock<HashMap<String, Session>>,
    memory: MemoryStore,
    scheduler: Scheduler,
    wasm: WasmEngine,
    http: HttpTool,
    native_policy: RwLock<NativePolicy>,
    http_policy: RwLock<HttpPolicy>,
    backoff: crate::adapters::backoff::Backoff,
    adapters: RwLock<AdapterRegistry>,
    mounts: RwLock<MountTable>,
    boot_ms: RwLock<u64>,
    boot_us: RwLock<u64>,
    activity: ActivityLog,
    started: Instant,
    recorder: crate::recorder::SessionRecorder,
    approvals: Arc<crate::approvals::ApprovalGate>,
    local_ai: crate::local_ai::LocalAiClient,
    ai_summary: parking_lot::Mutex<Option<String>>,
    ai_summary_in_flight: std::sync::atomic::AtomicBool,
    background_ai_summary: std::sync::atomic::AtomicBool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionInfo {
    pub id: String,
    pub name: String,
    pub caps: Capabilities,
    pub workspace: String,
}

impl Kernel {
    pub async fn boot(config: KernelConfig) -> Result<Self> {
        let started = Instant::now();
        std::fs::create_dir_all(&config.home)?;
        std::fs::create_dir_all(config.home.join("sessions"))?;
        let memory_path = if config.memory_only {
            None
        } else {
            Some(config.home.join("memory.redb"))
        };
        let memory_path_ref = memory_path.as_deref();
        let kernel = Self {
            inner: Arc::new(KernelInner {
                processes: Default::default(),
                http: HttpTool::new(&config.http)?,
                wasm: WasmEngine::new()?,
                memory: MemoryStore::open(memory_path_ref)?,
                scheduler: Scheduler::open(&config.home)?,
                sessions: RwLock::new(HashMap::new()),
                native_policy: RwLock::new(config.native.clone()),
                http_policy: RwLock::new(config.http.clone()),
                backoff: Default::default(),
                adapters: RwLock::new(AdapterRegistry::new(
                    config.home.clone(),
                    config.adapters.clone(),
                )),
                mounts: RwLock::new({
                    let file_cfg = crate::adapters::discover::load_adapter_config(&config.home);
                    MountTable::load(&config.home, &file_cfg.mounts_ro).unwrap_or_default()
                }),
                boot_ms: RwLock::new(0),
                boot_us: RwLock::new(0),
                activity: ActivityLog::new(),
                started: Instant::now(),
                recorder: crate::recorder::SessionRecorder::open(config.home.clone()),
                approvals: Arc::new(crate::approvals::ApprovalGate::new(config.home.clone())),
                local_ai: crate::local_ai::LocalAiClient::new(config.home.clone()),
                ai_summary: parking_lot::Mutex::new(None),
                ai_summary_in_flight: std::sync::atomic::AtomicBool::new(false),
                background_ai_summary: std::sync::atomic::AtomicBool::new(false),
                config,
            }),
        };
        kernel.ensure_session(
            &kernel.inner.config.default_session.clone(),
            Capabilities::all(),
        )?;
        kernel.start_workers();
        *kernel.inner.boot_ms.write() = started.elapsed().as_millis() as u64;
        *kernel.inner.boot_us.write() = started.elapsed().as_micros() as u64;
        kernel.record(
            "kernel",
            None,
            "OSminiAI is ready",
            json!({"boot_us": kernel.boot_us()}),
        );
        Ok(kernel)
    }

    pub fn uptime_ms(&self) -> u64 {
        self.inner.started.elapsed().as_millis() as u64
    }

    pub fn default_session(&self) -> &str {
        &self.inner.config.default_session
    }

    pub fn record(
        &self,
        kind: &str,
        session: Option<&str>,
        message: impl Into<String>,
        detail: Value,
    ) -> ActivityEvent {
        let secrets = crate::secrets::Store::load(&self.config().home).ok();
        let clean = |v: &str| secrets.as_ref().map(|s| s.text(v)).unwrap_or_default();
        let message = clean(&message.into());
        let mut detail = detail;
        if let Some(store) = &secrets {
            store.clean(&mut detail);
        } else {
            detail = Value::Null;
        }
        let event = self.inner.activity.record(
            clean(kind),
            session.map(clean),
            message,
            detail,
        );
        self.maybe_refresh_ai_summary();
        event
    }

    pub fn ai_summary(&self) -> Option<String> {
        self.inner.ai_summary.lock().clone()
    }

    pub fn enable_background_ai_summary(&self) {
        self.inner
            .background_ai_summary
            .store(true, std::sync::atomic::Ordering::Release);
    }

    fn maybe_refresh_ai_summary(&self) {
        if !self
            .inner
            .background_ai_summary
            .load(std::sync::atomic::Ordering::Acquire)
        {
            return;
        }
        if !self.inner.local_ai.config().enabled {
            return;
        }
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        if self
            .inner
            .ai_summary_in_flight
            .compare_exchange(
                false,
                true,
                std::sync::atomic::Ordering::AcqRel,
                std::sync::atomic::Ordering::Acquire,
            )
            .is_err()
        {
            return;
        }
        let kernel = self.clone();
        handle.spawn(async move {
            struct Guard(Kernel);
            impl Drop for Guard {
                fn drop(&mut self) {
                    self.0
                        .inner
                        .ai_summary_in_flight
                        .store(false, std::sync::atomic::Ordering::Release);
                }
            }
            let _guard = Guard(kernel.clone());
            let text = kernel
                .native_recent(8)
                .into_iter()
                .map(|event| event.message)
                .collect::<Vec<_>>()
                .join("; ");
            if text.trim().is_empty() {
                return;
            }
            let summary = kernel.local_ai().summarize(&text).await;
            *kernel.inner.ai_summary.lock() = crate::secrets::Store::load(&kernel.config().home)
                .ok()
                .map(|s| s.text(&summary));
        });
    }

    pub(crate) fn native_recent(&self, limit: usize) -> Vec<ActivityEvent> {
        self.inner.activity.native_recent(limit)
    }

    pub fn activity_recent(&self, limit: usize) -> Vec<ActivityEvent> {
        self.inner.activity.recent(limit)
    }

    pub fn subscribe_activity(&self) -> broadcast::Receiver<ActivityEvent> {
        self.inner.activity.subscribe()
    }

    pub fn workspace_file_count(&self, session_id: &str) -> Result<usize> {
        let paths = self.vfs_glob(session_id, "**")?;
        let mut count = 0usize;
        for path in paths {
            if self.vfs_stat(session_id, &path)?.is_file {
                count += 1;
            }
        }
        Ok(count)
    }

    pub fn boot_ms(&self) -> u64 {
        *self.inner.boot_ms.read()
    }

    pub fn boot_us(&self) -> u64 {
        *self.inner.boot_us.read()
    }

    pub fn config(&self) -> &KernelConfig {
        &self.inner.config
    }

    pub fn set_http_policy(&self, policy: HttpPolicy) {
        *self.inner.http_policy.write() = policy;
    }

    pub fn set_native_policy(&self, policy: NativePolicy) {
        *self.inner.native_policy.write() = policy;
    }

    pub fn http_policy(&self) -> HttpPolicy {
        self.inner.http_policy.read().clone()
    }

    pub fn native_policy(&self) -> NativePolicy {
        self.inner.native_policy.read().clone()
    }

    pub fn set_adapter_policy(&self, policy: AdapterPolicy) {
        self.inner.adapters.write().set_policy(policy);
    }

    pub fn set_adapter_config(&self, config: AdapterFileConfig) {
        let adapters = self.inner.adapters.read();
        let policy = adapters.policy().clone();
        let pool = adapters.pool();
        let warm = pool.is_enabled();
        let idle_ms = pool.idle_ms();
        drop(adapters);
        let next = AdapterRegistry::with_config_and_pool(
            self.inner.config.home.clone(),
            config,
            policy,
            pool,
        );
        if warm {
            next.enable_warm_browser();
            next.set_browser_idle_ms(idle_ms);
        }
        *self.inner.adapters.write() = next;
    }

    pub fn enable_warm_browser(&self) {
        self.inner.adapters.read().enable_warm_browser();
    }

    pub fn set_browser_idle_ms(&self, idle_ms: u64) {
        self.inner.adapters.read().set_browser_idle_ms(idle_ms);
    }

    pub async fn shutdown_warm_browser(&self) {
        self.inner.adapters.read().shutdown_warm_browser().await;
    }

    pub(crate) async fn close_login(&self, session: &str) {
        let pool = self.inner.adapters.read().pool();
        pool.shutdown_logins(Some(session)).await;
    }

    pub fn warm_browser_enabled(&self) -> bool {
        self.inner.adapters.read().pool().is_enabled()
    }

    pub async fn warm_browser_launches(&self) -> u64 {
        self.inner.adapters.read().pool().launches().await
    }

    pub async fn warm_browser_extra_tabs(&self) -> u64 {
        self.inner.adapters.read().pool().extra_tab_creates().await
    }

    pub async fn warm_browser_idle_tab(&self) -> Option<String> {
        self.inner.adapters.read().pool().idle_tab_id().await
    }

    pub(crate) fn adapters_pool(&self) -> std::sync::Arc<crate::adapters::pool::BrowserPool> {
        self.inner.adapters.read().pool()
    }

    pub fn adapters_list(&self) -> Vec<AdapterInfo> {
        self.inner.adapters.read().list()
    }

    pub fn adapter_policy_snapshot(&self) -> AdapterPolicy {
        self.inner.adapters.read().policy().clone()
    }

    pub fn adapter_timeouts(&self) -> std::collections::HashMap<String, u64> {
        self.inner.adapters.read().file_config().timeouts.clone()
    }

    pub(crate) fn processes(&self) -> &crate::processes::Processes {
        &self.inner.processes
    }

    fn safe_mounts(&self) -> Result<MountTable> {
        let mut mounts = self.inner.mounts.read().clone();
        let home = &self.config().home;
        let mut roots = vec![];
        // Team history holds its token, messages and wake settings.
        if home.join("private-secrets").try_exists()?
            || home.join("team").try_exists()?
            || crate::host::load(home)?.remote_mcp
        {
            roots.push(home.canonicalize()?);
        }
        for client in [
            crate::companion::team::credentials_dir(home),
            home.join("team-client"),
        ] {
            if client.try_exists()? {
                roots.push(client.canonicalize()?);
            }
        }
        if !roots.is_empty() {
            for m in mounts.list() {
                let path = std::path::Path::new(&m.host_path).canonicalize()?;
                if roots.iter().any(|root| path.starts_with(root) || root.starts_with(&path)) {
                    mounts.remove(&m.alias)?;
                }
            }
        }
        Ok(mounts)
    }

    fn file_mounts(&self) -> Result<MountTable> {
        let home = &self.inner.config.home;
        crate::host::load(home)?.mounts(home, self.safe_mounts()?)
    }

    pub fn mounts_list(&self) -> Vec<RoMount> {
        self.file_mounts().unwrap_or_else(|_| self.inner.mounts.read().clone()).list()
    }

    pub fn mount_add(&self, host_path: &str, alias: &str, persist: bool) -> Result<RoMount> {
        if crate::host::load(&self.inner.config.home)?.projects.contains_key(alias.trim()) {
            return Err(OsMiniError::Conflict("alias already bound".into()));
        }
        let mut mounts = self.inner.mounts.write();
        let mount = mounts.add(host_path, alias)?;
        if persist {
            mounts.persist(&self.inner.config.home)?;
        }
        Ok(mount)
    }

    pub fn mount_remove(&self, alias: &str, persist: bool) -> Result<RoMount> {
        let mut mounts = self.inner.mounts.write();
        let mount = mounts.remove(alias)?;
        if persist {
            mounts.persist(&self.inner.config.home)?;
        }
        Ok(mount)
    }

    pub async fn adapter_run(
        &self,
        session_id: &str,
        tool: &str,
        args: Value,
    ) -> Result<AdapterRunResult> {
        let timer = crate::usage_log::Timer::start(
            self.inner.config.home.clone(),
            "adapters run".into(),
        );
        let result = self.adapter_run_with_cli_timer(session_id, tool, args).await;
        if let Some(timer) = timer {
            timer.finish_with_error(i32::from(result.is_err()), result.as_ref().err());
        }
        result
    }

    /// Dispatch when the caller already owns the command usage timer.
    pub async fn adapter_run_with_cli_timer(
        &self,
        session_id: &str,
        tool: &str,
        args: Value,
    ) -> Result<AdapterRunResult> {
        let session = self.session(session_id)?;
        Self::require(&session, session.caps.allow_adapters, "allow_adapters")?;
        Self::require(&session, session.caps.allow_exec, "allow_exec")?;
        let writes_output = tool != "headless_browser_dump_dom"
            && tool != "headless_browser_close"
            && tool != "headless_browser_list_tabs"
            && tool != "headless_browser_close_tab"
            && tool != "headless_browser_page_map"
            && tool != "headless_browser_observe"
            || args.get("output").and_then(|v| v.as_str()).is_some()
            || args.get("save_screenshot").and_then(|v| v.as_bool()) == Some(true);
        if writes_output {
            Self::require(&session, session.caps.vfs_write, "vfs_write")?;
        } else {
            Self::require(&session, session.caps.vfs_read, "vfs_read")?;
        }
        let snapshot = args
            .get("snapshot")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if snapshot {
            Self::require(&session, session.caps.allow_snapshot, "allow_snapshot")?;
        }
        let mut registry = self.inner.adapters.read().clone();
        if tool.starts_with("headless_browser_") {
            registry.select_session(session_id)?;
            let steps = if tool == "headless_browser_interact" {
                crate::adapters::cdp::parse_steps(&args)?
            } else {
                Vec::new()
            };
            let reads_files = steps
                .iter()
                .any(|s| matches!(s.action.as_str(), "upload" | "restore_storage"))
                || args.get("state_in").is_some()
                || ["hook_js", "init_script"]
                    .iter()
                    .filter_map(|k| args[*k].as_str())
                    .any(crate::adapters::qa::script_path)
                || crate::adapters::cdp::parse_overrides(&args)?
                    .iter()
                    .any(|r| r.body.is_none());
            if reads_files && !session.caps.vfs_read {
                Self::require(&session, false, "vfs_read")?;
            }
            // output_host writes a real host file (sandboxed to the workspace,
            // current directory and mounts): needs vfs_write and, when the
            // approval gate is on, an explicit approval.
            let host_paths: Vec<String> = steps
                .iter()
                .filter_map(|s| s.output_host.clone())
                .chain(
                    [
                        args["state_out"].as_str(),
                        crate::adapters::qa::screenshot_path(&args)
                            .filter(|_| tool == "headless_browser_screenshot"),
                    ]
                    .into_iter()
                    .flatten()
                    .filter(|p| !p.starts_with("vfs://"))
                    .map(String::from),
                )
                .chain(
                    args.get("output_host")
                        .and_then(|v| v.as_str())
                        .map(String::from),
                )
                .filter(|p| !p.trim().is_empty())
                .collect();
            if !host_paths.is_empty() {
                Self::require(&session, session.caps.vfs_write, "vfs_write")?;
                for path in &host_paths {
                    self.inner.approvals.require(
                        "write",
                        &format!("Write host file: {path}"),
                        Some(session_id),
                        json!({"path": path, "tool": tool}),
                    )?;
                }
            }
        }
        let mounts = self.safe_mounts()?;
        let key = if tool == "headless_custom_run" {
            format!("{tool}:{}", args["name"].as_str().unwrap_or_default())
        } else {
            tool.to_owned()
        };
        let home = &self.inner.config.home;
        self.inner.backoff.check(home, &key)?;
        let start = std::time::Instant::now();
        let result = registry
            .run(&session.vfs, tool, &args, snapshot, &mounts)
            .await;
        self.inner
            .backoff
            .finish(home, &key, start.elapsed(), result.as_ref().err());
        let result = result?;
        self.record(
            "adapter",
            Some(session_id),
            format!("Ran adapter tool {tool}"),
            json!({"tool": tool, "status": result.status, "outputs": result.outputs}),
        );
        self.inner.recorder.record(tool, args);
        Ok(result)
    }

    pub fn recorder(&self) -> &crate::recorder::SessionRecorder {
        &self.inner.recorder
    }

    pub fn approvals(&self) -> Arc<crate::approvals::ApprovalGate> {
        self.inner.approvals.clone()
    }

    pub fn local_ai(&self) -> &crate::local_ai::LocalAiClient {
        &self.inner.local_ai
    }

    pub fn approval_alert(&self) -> Option<String> {
        self.inner.approvals.pending_alert()
    }

    fn start_workers(&self) {
        let workers = self.inner.config.workers.max(1);
        for _ in 0..workers {
            let weak = Arc::downgrade(&self.inner);
            let notify = self.inner.scheduler.notify.clone();
            tokio::spawn(async move {
                while let Some(inner) = weak.upgrade() {
                    let ready = notify.notified();
                    if let Some(task) = inner.scheduler.take_ready() {
                        Kernel { inner }.execute_task(task).await;
                    } else {
                        drop(inner);
                        let _ = tokio::time::timeout(std::time::Duration::from_millis(250), ready)
                            .await;
                    }
                }
            });
        }
    }

    async fn execute_task(&self, task: Task) {
        if self.inner.scheduler.is_cancelled(&task.id) {
            return;
        }
        let home = &self.config().home;
        let result = self
            .run_task_payload(&task)
            .await
            .map(|v| crate::secrets::scrub(home, v))
            .map_err(|e| {
                OsMiniError::msg(
                    crate::secrets::Store::load(home)
                        .map(|s| s.text(&e.to_string()))
                        .unwrap_or_default(),
                )
            });
        match result {
            Ok(value) => {
                let failed = match task.payload["kind"].as_str() {
                    Some("command") => value["status"] != 0,
                    Some("skill") => value["ok"] == false,
                    Some("tool") if task.payload["tool"] == "native_run" => value["status"] != 0,
                    Some("tool") if task.payload["tool"] == "skills_run" => value["ok"] == false,
                    _ => false,
                };
                if failed {
                    self.inner.scheduler.finish(
                        &task.id,
                        TaskStatus::Failed,
                        Some(value),
                        Some("tool reported failure".into()),
                    );
                    self.record(
                        "task",
                        Some(&task.session_id),
                        format!("Task '{}' failed", task.name),
                        json!({"id":task.id,"status":"failed"}),
                    );
                    return;
                }
                self.inner
                    .scheduler
                    .finish(&task.id, TaskStatus::Succeeded, Some(value), None);
                self.record(
                    "task",
                    Some(&task.session_id),
                    format!("Task '{}' finished", task.name),
                    json!({"id": task.id, "status": "succeeded"}),
                );
            }
            Err(err) => {
                self.inner.scheduler.finish(
                    &task.id,
                    TaskStatus::Failed,
                    None,
                    Some(err.to_string()),
                );
                self.record(
                    "task",
                    Some(&task.session_id),
                    format!("Task '{}' failed", task.name),
                    json!({"id": task.id, "status": "failed", "error": err.to_string()}),
                );
            }
        }
    }

    async fn run_task_payload(&self, task: &Task) -> Result<Value> {
        let kind = task
            .payload
            .get("kind")
            .and_then(|v| v.as_str())
            .unwrap_or("echo");
        match kind {
            "tool" | "command" | "skill" => {
                let (name, mut args) = match kind {
                    "command" => ("native_run", task.payload.clone()),
                    "skill" => ("skills_run", task.payload.clone()),
                    _ => (
                        required_str(&task.payload, "tool")?,
                        task.payload.get("arguments").cloned().unwrap_or(json!({})),
                    ),
                };
                if !matches!(
                    name,
                    "native_run"
                        | "skills_run"
                        | "vfs_read"
                        | "vfs_write"
                        | "vfs_append"
                        | "vfs_list"
                        | "vfs_stat"
                        | "vfs_glob"
                        | "vfs_search"
                        | "http_fetch"
                        | "memory_set"
                        | "memory_get"
                        | "wasm_run"
                        | "snapshot_create"
                ) {
                    return Err(OsMiniError::Permission(
                        "tool unavailable to scheduler".into(),
                    ));
                }
                if !args.is_object() {
                    return Err(OsMiniError::Invalid("expected arguments object".into()));
                }
                args["session"] = json!(task.session_id);
                crate::McpServer::new(self.clone()).invoke(name, args).await
            }
            "echo" => Ok(task.payload.clone()),
            "sleep" => {
                let ms = task
                    .payload
                    .get("ms")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(10);
                tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
                Ok(json!({"slept_ms": ms}))
            }
            "vfs_write" => {
                let path = required_str(&task.payload, "path")?;
                let content = required_str(&task.payload, "content")?;
                self.vfs_write(&task.session_id, path, content.as_bytes())?;
                Ok(json!({"wrote": path}))
            }
            "memory_set" => {
                let ns = required_str(&task.payload, "namespace")?;
                let key = required_str(&task.payload, "key")?;
                let value = task.payload.get("value").cloned().unwrap_or(Value::Null);
                let entry = self.memory_set(&task.session_id, ns, key, value, vec![], None)?;
                Ok(serde_json::to_value(entry)?)
            }
            other => Err(OsMiniError::Invalid(format!("unknown task kind {other}"))),
        }
    }

    pub fn ensure_session(&self, id: &str, caps: Capabilities) -> Result<SessionInfo> {
        if let Some(existing) = self.inner.sessions.read().get(id) {
            return Ok(session_info(existing));
        }
        self.create_session(Some(id), id, caps)
    }

    pub fn create_session(
        &self,
        id: Option<&str>,
        name: &str,
        caps: Capabilities,
    ) -> Result<SessionInfo> {
        let id = id
            .map(|s| s.to_string())
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        if self.inner.sessions.read().contains_key(&id) {
            return Err(OsMiniError::Conflict(format!(
                "session {id} already exists"
            )));
        }
        let root = self.session_root(&id);
        let vfs = Vfs::open(&root)?;
        let session = Session {
            id: id.clone(),
            name: name.to_string(),
            caps,
            vfs,
        };
        let info = session_info(&session);
        self.inner.sessions.write().insert(id.clone(), session);
        self.record(
            "session",
            Some(&id),
            format!("Opened workspace '{id}'"),
            json!({"name": name}),
        );
        Ok(info)
    }

    pub fn list_sessions(&self) -> Vec<SessionInfo> {
        let mut out: Vec<_> = self
            .inner
            .sessions
            .read()
            .values()
            .map(session_info)
            .collect();
        out.sort_by(|a, b| a.id.cmp(&b.id));
        out
    }

    pub fn session(&self, id: &str) -> Result<Session> {
        self.inner
            .sessions
            .read()
            .get(id)
            .cloned()
            .ok_or_else(|| OsMiniError::NotFound(format!("session {id}")))
    }

    fn session_root(&self, id: &str) -> PathBuf {
        self.inner
            .config
            .home
            .join("sessions")
            .join(sanitize_id(id))
    }

    fn require(session: &Session, allowed: bool, cap: &str) -> Result<()> {
        if allowed {
            Ok(())
        } else {
            Err(OsMiniError::Permission(format!(
                "session {} lacks capability {cap}",
                session.id
            )))
        }
    }

    pub fn vfs_read(&self, session_id: &str, path: &str) -> Result<Vec<u8>> {
        let session = self.session(session_id)?;
        Self::require(&session, session.caps.vfs_read, "vfs_read")?;
        if MountTable::is_mount_path(path) {
            return self.file_mounts()?.read(path);
        }
        let bytes = session.vfs.read(path)?;
        self.inner
            .recorder
            .record("vfs_read", json!({"path": path}));
        Ok(bytes)
    }

    pub fn vfs_write(&self, session_id: &str, path: &str, data: &[u8]) -> Result<()> {
        self.vfs_write_as(session_id, path, data, None)
    }

    pub(crate) fn vfs_write_as(&self, session_id: &str, path: &str, data: &[u8], owner: Option<&str>) -> Result<()> {
        let session = self.session(session_id)?;
        Self::require(&session, session.caps.vfs_write, "vfs_write")?;
        if MountTable::is_mount_path(path) {
            self.file_mounts()?;
            return crate::host::edit(&self.inner.config.home, session_id, path, "write", data);
        }
        if crate::approvals::path_looks_outside_workspace(path) {
            self.inner.approvals.require(
                "write",
                &format!("Write outside the workspace: {path}"),
                Some(session_id),
                json!({"path": path}),
            )?;
        }
        session.vfs.write_as(path, data, owner)?;
        self.record(
            "vfs",
            Some(session_id),
            format!("Wrote {path}"),
            json!({"op": "write", "path": path, "bytes": data.len()}),
        );
        self.inner
            .recorder
            .record("vfs_write", json!({"path": path, "content": String::from_utf8_lossy(data)}));
        Ok(())
    }

    pub fn vfs_append(&self, session_id: &str, path: &str, data: &[u8]) -> Result<()> {
        self.vfs_append_as(session_id, path, data, None)
    }

    pub(crate) fn vfs_append_as(&self, session_id: &str, path: &str, data: &[u8], owner: Option<&str>) -> Result<()> {
        let session = self.session(session_id)?;
        Self::require(&session, session.caps.vfs_write, "vfs_write")?;
        if MountTable::is_mount_path(path) {
            self.file_mounts()?;
            return crate::host::edit(&self.inner.config.home, session_id, path, "append", data);
        }
        if crate::approvals::path_looks_outside_workspace(path) {
            self.inner.approvals.require(
                "write",
                &format!("Write outside the workspace: {path}"),
                Some(session_id),
                json!({"path": path}),
            )?;
        }
        session.vfs.append_as(path, data, owner)?;
        self.record(
            "vfs",
            Some(session_id),
            format!("Updated {path}"),
            json!({"op": "append", "path": path, "bytes": data.len()}),
        );
        self.inner.recorder.record(
            "vfs_append",
            json!({"path": path, "content": String::from_utf8_lossy(data)}),
        );
        Ok(())
    }

    pub fn vfs_delete(&self, session_id: &str, path: &str) -> Result<()> {
        self.vfs_delete_as(session_id, path, None)
    }

    pub(crate) fn vfs_delete_as(&self, session_id: &str, path: &str, owner: Option<&str>) -> Result<()> {
        let session = self.session(session_id)?;
        Self::require(&session, session.caps.vfs_write, "vfs_write")?;
        if MountTable::is_mount_path(path) {
            self.file_mounts()?;
            return crate::host::edit(&self.inner.config.home, session_id, path, "delete", &[]);
        }
        match self.inner.approvals.require(
            "delete",
            &format!("Delete {path}"),
            Some(session_id),
            json!({"path": path}),
        )? {
            crate::approvals::ApprovalDecision::Undo => {
                if let Some((_, id)) = self.inner.approvals.last_snapshot() {
                    let _ = self.snapshot_rollback(session_id, &id);
                }
                return Err(OsMiniError::Cancelled);
            }
            crate::approvals::ApprovalDecision::Deny => {
                return Err(OsMiniError::Permission("this delete was denied".into()));
            }
            crate::approvals::ApprovalDecision::Allow => {}
        }
        session.vfs.delete_as(path, owner)?;
        self.record(
            "vfs",
            Some(session_id),
            format!("Deleted {path}"),
            json!({"op": "delete", "path": path}),
        );
        Ok(())
    }

    pub fn vfs_list(&self, session_id: &str, path: &str) -> Result<Vec<FileStat>> {
        let session = self.session(session_id)?;
        Self::require(&session, session.caps.vfs_read, "vfs_read")?;
        if MountTable::is_mount_path(path) {
            return self.file_mounts()?.list_dir(path);
        }
        let mut entries = session.vfs.list(path)?;
        if (path.is_empty() || path == "." || path == "/") && !self.file_mounts()?.is_empty() {
            entries.push(crate::vfs::FileStat {
                path: "mounts".into(),
                is_dir: true,
                is_file: false,
                size: 0,
                modified_ms: 0,
                hash: None,
            });
        }
        Ok(entries)
    }

    pub fn vfs_glob(&self, session_id: &str, pattern: &str) -> Result<Vec<String>> {
        let session = self.session(session_id)?;
        Self::require(&session, session.caps.vfs_read, "vfs_read")?;
        let mut hits = session.vfs.glob(pattern)?;
        hits.extend(self.file_mounts()?.glob(pattern)?);
        hits.sort();
        hits.dedup();
        Ok(hits)
    }

    pub fn vfs_search(
        &self,
        session_id: &str,
        pattern: &str,
        query: Option<&str>,
    ) -> Result<Vec<DiffEntry>> {
        let session = self.session(session_id)?;
        Self::require(&session, session.caps.vfs_read, "vfs_read")?;
        session.vfs.search(pattern, query)
    }

    pub fn vfs_stat(&self, session_id: &str, path: &str) -> Result<FileStat> {
        let session = self.session(session_id)?;
        Self::require(&session, session.caps.vfs_read, "vfs_read")?;
        if MountTable::is_mount_path(path) {
            return self.file_mounts()?.stat(path);
        }
        session.vfs.stat(path)
    }

    pub fn vfs_diff(&self, session_id: &str, left: &str, right: &str) -> Result<String> {
        let session = self.session(session_id)?;
        Self::require(&session, session.caps.vfs_read, "vfs_read")?;
        session.vfs.diff_files(left, right)
    }

    pub fn snapshot_create(&self, session_id: &str, name: Option<&str>) -> Result<SnapshotMeta> {
        let session = self.session(session_id)?;
        Self::require(&session, session.caps.allow_snapshot, "allow_snapshot")?;
        let meta = session.vfs.snapshot_create(name)?;
        self.inner
            .approvals
            .remember_snapshot(session_id, &meta.id);
        self.record(
            "snapshot",
            Some(session_id),
            format!("Saved snapshot '{}'", meta.name),
            json!({"op": "create", "id": meta.id, "files": meta.file_count}),
        );
        self.inner
            .recorder
            .record("snapshot_create", json!({"name": meta.name}));
        Ok(meta)
    }

    pub async fn snapshot_create_named(
        &self,
        session_id: &str,
        name: Option<&str>,
    ) -> Result<crate::vfs::SnapshotMeta> {
        if name.map(|s| !s.trim().is_empty()).unwrap_or(false) {
            return self.snapshot_create(session_id, name);
        }
        let hint = self
            .activity_recent(6)
            .into_iter()
            .map(|event| event.message)
            .collect::<Vec<_>>()
            .join("; ");
        let generated = self.local_ai().snapshot_name(&hint).await;
        self.snapshot_create(session_id, Some(&generated))
    }

    pub fn snapshot_list(&self, session_id: &str) -> Result<Vec<SnapshotMeta>> {
        let session = self.session(session_id)?;
        Self::require(&session, session.caps.vfs_read, "vfs_read")?;
        session.vfs.snapshot_list()
    }

    pub fn snapshot_diff(
        &self,
        session_id: &str,
        left: &str,
        right: &str,
    ) -> Result<Vec<DiffEntry>> {
        let session = self.session(session_id)?;
        Self::require(&session, session.caps.vfs_read, "vfs_read")?;
        session.vfs.snapshot_diff(left, right)
    }

    pub fn snapshot_rollback(&self, session_id: &str, id: &str) -> Result<SnapshotMeta> {
        let session = self.session(session_id)?;
        Self::require(&session, session.caps.allow_snapshot, "allow_snapshot")?;
        Self::require(&session, session.caps.vfs_write, "vfs_write")?;
        let meta = session.vfs.snapshot_rollback(id)?;
        self.record(
            "snapshot",
            Some(session_id),
            format!("Restored snapshot '{}'", meta.name),
            json!({"op": "rollback", "id": meta.id}),
        );
        Ok(meta)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn wasm_run(
        &self,
        session_id: &str,
        wasm: &[u8],
        args: &[String],
        stdin: &[u8],
        func: Option<&str>,
        func_args: &[i32],
        fuel: Option<u64>,
        timeout_ms: Option<u64>,
    ) -> Result<WasmResult> {
        let session = self.session(session_id)?;
        Self::require(&session, session.caps.allow_wasm, "allow_wasm")?;
        let mut limits = self.inner.config.wasm.clone();
        if let Some(fuel) = fuel {
            limits.fuel = fuel;
        }
        if let Some(timeout_ms) = timeout_ms {
            limits.timeout_ms = timeout_ms;
        }
        let gate = session.vfs.lease_gate()?;
        let _guard = gate.read()?;
        session.vfs.check_leases(None, None)?;
        let result = self.inner.wasm.run(
            wasm,
            session.vfs.workspace(),
            args,
            stdin,
            &limits,
            func,
            func_args,
        )?;
        self.record(
            "wasm",
            Some(session_id),
            "Ran a sandboxed Wasm task".to_string(),
            json!({
                "func": func,
                "result": result.result,
                "duration_ms": result.duration_ms
            }),
        );
        Ok(result)
    }

    pub fn wasm_clear_cache(&self) {
        self.inner.wasm.clear_module_cache();
    }

    pub async fn native_run(
        &self,
        session_id: &str,
        program: &str,
        args: &[String],
        timeout_ms: Option<u64>,
    ) -> Result<NativeResult> {
        let result: NativeResult = serde_json::from_value(self.execute(session_id, crate::processes::Request {
            program, args, timeout: timeout_ms, cwd: None, stdin: None, background: false,
        }).await?)?;
        self.record(
            "native",
            Some(session_id),
            format!("Ran host command {program}"),
            json!({"program": program, "status": result.status}),
        );
        Ok(result)
    }

    pub async fn http_fetch(&self, session_id: &str, req: HttpRequest) -> Result<HttpResponse> {
        self.http_binary(session_id, req, Default::default()).await
    }

    pub async fn http_binary(&self, session_id: &str, req: HttpRequest, opts: crate::http_tool::BinaryOptions) -> Result<HttpResponse> {
        let session = self.session(session_id)?;
        Self::require(&session, session.caps.allow_net, "allow_net")?;
        let policy = self.inner.http_policy.read().clone();
        crate::http_tool::check_url_policy(&policy, &req.url)?;
        let home = &self.inner.config.home;
        let body = opts.body(&req, |path| {
            Self::require(&session, session.caps.vfs_read, "vfs_read")?;
            crate::transfer::read(home, &session.vfs, path)
        })?;
        if let Some(path) = &opts.save_to {
            Self::require(&session, session.caps.vfs_write, "vfs_write")?;
            crate::transfer::resolve(home, &session.vfs, path, false)?;
        }
        let (response, bytes) = self
            .inner
            .http
            .transfer(
                &policy,
                req,
                &opts,
                body,
                crate::secrets::Store::load(home)?,
            )
            .await?;
        if let Some(path) = &opts.save_to {
            crate::transfer::resolve(home, &session.vfs, path, false)?;
            self.vfs_write(session_id, path, &bytes)?;
        }
        Ok(response)
    }

    pub fn memory_set(
        &self,
        session_id: &str,
        namespace: &str,
        key: &str,
        value: Value,
        tags: Vec<String>,
        ttl_ms: Option<u64>,
    ) -> Result<MemoryEntry> {
        let session = self.session(session_id)?;
        Self::require(&session, session.caps.allow_memory, "allow_memory")?;
        let entry = self.inner.memory.set(namespace, key, value, tags, ttl_ms)?;
        self.record(
            "memory",
            Some(session_id),
            format!("Saved memory {namespace}/{key}"),
            json!({"op": "set", "namespace": namespace, "key": key}),
        );
        Ok(entry)
    }

    pub fn memory_get(&self, session_id: &str, namespace: &str, key: &str) -> Result<MemoryEntry> {
        let session = self.session(session_id)?;
        Self::require(&session, session.caps.allow_memory, "allow_memory")?;
        self.inner.memory.get(namespace, key)
    }

    pub fn memory_delete(&self, session_id: &str, namespace: &str, key: &str) -> Result<bool> {
        let session = self.session(session_id)?;
        Self::require(&session, session.caps.allow_memory, "allow_memory")?;
        let removed = self.inner.memory.delete(namespace, key)?;
        if removed {
            self.record(
                "memory",
                Some(session_id),
                format!("Deleted memory {namespace}/{key}"),
                json!({"op": "delete", "namespace": namespace, "key": key}),
            );
        }
        Ok(removed)
    }

    pub fn memory_search(
        &self,
        session_id: &str,
        namespace: Option<&str>,
        query: Option<&str>,
        tag: Option<&str>,
    ) -> Result<Vec<MemoryEntry>> {
        let session = self.session(session_id)?;
        Self::require(&session, session.caps.allow_memory, "allow_memory")?;
        self.inner.memory.search(namespace, query, tag)
    }

    pub fn publish(&self, session_id: &str, topic: &str, payload: Value) -> Result<BusEvent> {
        let session = self.session(session_id)?;
        Self::require(&session, session.caps.allow_memory, "allow_memory")?;
        let event = self
            .inner
            .memory
            .publish(topic, payload, Some(session_id.to_string()));
        self.record(
            "pubsub",
            Some(session_id),
            format!("Published {topic}"),
            json!({"topic": topic, "payload": event.payload}),
        );
        Ok(event)
    }

    pub fn subscribe(&self) -> broadcast::Receiver<BusEvent> {
        self.inner.memory.bus.subscribe()
    }

    pub fn task_submit(
        &self,
        session_id: &str,
        name: &str,
        priority: i32,
        deps: Vec<String>,
        payload: Value,
    ) -> Result<Task> {
        let _ = self.session(session_id)?;
        if payload.get("schedule").is_some() && session_id != self.default_session() {
            return Err(OsMiniError::Invalid(
                "recurring jobs require the default session".into(),
            ));
        }
        let store = crate::secrets::Store::load(&self.config().home)?;
        let mut clean = payload.clone();
        store.clean(&mut clean);
        if clean != payload || store.text(name) != name {
            return Err(OsMiniError::Invalid("secret in task definition".into()));
        }
        let task = self
            .inner
            .scheduler
            .submit(session_id, name, priority, deps, payload)?;
        self.record(
            "task",
            Some(session_id),
            format!("Queued task '{}'", task.name),
            json!({"id": task.id, "status": "pending"}),
        );
        Ok(task)
    }

    pub fn task_status(&self, id: &str) -> Result<Task> {
        self.inner.scheduler.status(id)
    }

    pub fn task_list(&self, session_id: Option<&str>) -> Vec<Task> {
        self.inner.scheduler.list(session_id)
    }

    pub fn task_cancel(&self, id: &str) -> Result<Task> {
        self.inner.scheduler.cancel(id)
    }

    pub async fn wait_task(&self, id: &str, timeout_ms: u64) -> Result<Task> {
        let started = Instant::now();
        loop {
            let task = self.task_status(id)?;
            if !task.runs.is_empty() || matches!(
                task.status,
                TaskStatus::Succeeded | TaskStatus::Failed | TaskStatus::Cancelled
            ) {
                return Ok(task);
            }
            if started.elapsed().as_millis() as u64 > timeout_ms {
                return Err(OsMiniError::Timeout(timeout_ms));
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    }
}

fn session_info(session: &Session) -> SessionInfo {
    SessionInfo {
        id: session.id.clone(),
        name: session.name.clone(),
        caps: session.caps.clone(),
        workspace: session.vfs.workspace().display().to_string(),
    }
}

fn sanitize_id(id: &str) -> String {
    id.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn required_str<'a>(value: &'a Value, key: &str) -> Result<&'a str> {
    value
        .get(key)
        .and_then(|v| v.as_str())
        .ok_or_else(|| OsMiniError::Invalid(format!("missing {key}")))
}
