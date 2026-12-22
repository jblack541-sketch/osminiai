use crate::adapters::discover::{AdapterFileConfig, AdapterPolicy};
use crate::adapters::{AdapterInfo, AdapterRegistry, AdapterRunResult};
use crate::config::{Capabilities, HttpPolicy, KernelConfig, NativePolicy};
use crate::error::{OsMiniError, Result};
use crate::http_tool::{HttpRequest, HttpResponse, HttpTool};
use crate::memory::{BusEvent, MemoryEntry, MemoryStore};
use crate::native::{run_native, NativeResult};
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
    config: KernelConfig,
    sessions: RwLock<HashMap<String, Session>>,
    memory: MemoryStore,
    scheduler: Scheduler,
    wasm: WasmEngine,
    http: HttpTool,
    native_policy: RwLock<NativePolicy>,
    http_policy: RwLock<HttpPolicy>,
    adapters: RwLock<AdapterRegistry>,
    boot_ms: RwLock<u64>,
    boot_us: RwLock<u64>,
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
                http: HttpTool::new(&config.http)?,
                wasm: WasmEngine::new()?,
                memory: MemoryStore::open(memory_path_ref)?,
                scheduler: Scheduler::new(),
                sessions: RwLock::new(HashMap::new()),
                native_policy: RwLock::new(config.native.clone()),
                http_policy: RwLock::new(config.http.clone()),
                adapters: RwLock::new(AdapterRegistry::new(
                    config.home.clone(),
                    config.adapters.clone(),
                )),
                boot_ms: RwLock::new(0),
                boot_us: RwLock::new(0),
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
        Ok(kernel)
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
        let policy = self.inner.adapters.read().policy().clone();
        *self.inner.adapters.write() =
            AdapterRegistry::with_config(self.inner.config.home.clone(), config, policy);
    }

    pub fn adapters_list(&self) -> Vec<AdapterInfo> {
        self.inner.adapters.read().list()
    }

    pub async fn adapter_run(
        &self,
        session_id: &str,
        tool: &str,
        args: Value,
    ) -> Result<AdapterRunResult> {
        let session = self.session(session_id)?;
        Self::require(&session, session.caps.allow_adapters, "allow_adapters")?;
        Self::require(&session, session.caps.allow_exec, "allow_exec")?;
        let writes_output = tool != "headless_browser_dump_dom"
            || args.get("output").and_then(|v| v.as_str()).is_some();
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
        let registry = self.inner.adapters.read().clone();
        registry.run(&session.vfs, tool, &args, snapshot).await
    }

    fn start_workers(&self) {
        let workers = self.inner.config.workers.max(1);
        for _ in 0..workers {
            let kernel = self.clone();
            tokio::spawn(async move {
                loop {
                    let task = kernel.inner.scheduler.next_ready().await;
                    kernel.execute_task(task).await;
                }
            });
        }
    }

    async fn execute_task(&self, task: Task) {
        if self.inner.scheduler.is_cancelled(&task.id) {
            return;
        }
        let result = self.run_task_payload(&task).await;
        match result {
            Ok(value) => {
                self.inner
                    .scheduler
                    .finish(&task.id, TaskStatus::Succeeded, Some(value), None)
            }
            Err(err) => self.inner.scheduler.finish(
                &task.id,
                TaskStatus::Failed,
                None,
                Some(err.to_string()),
            ),
        }
    }

    async fn run_task_payload(&self, task: &Task) -> Result<Value> {
        let kind = task
            .payload
            .get("kind")
            .and_then(|v| v.as_str())
            .unwrap_or("echo");
        match kind {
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
        self.inner.sessions.write().insert(id, session);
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
        session.vfs.read(path)
    }

    pub fn vfs_write(&self, session_id: &str, path: &str, data: &[u8]) -> Result<()> {
        let session = self.session(session_id)?;
        Self::require(&session, session.caps.vfs_write, "vfs_write")?;
        session.vfs.write(path, data)
    }

    pub fn vfs_append(&self, session_id: &str, path: &str, data: &[u8]) -> Result<()> {
        let session = self.session(session_id)?;
        Self::require(&session, session.caps.vfs_write, "vfs_write")?;
        session.vfs.append(path, data)
    }

    pub fn vfs_delete(&self, session_id: &str, path: &str) -> Result<()> {
        let session = self.session(session_id)?;
        Self::require(&session, session.caps.vfs_write, "vfs_write")?;
        session.vfs.delete(path)
    }

    pub fn vfs_list(&self, session_id: &str, path: &str) -> Result<Vec<FileStat>> {
        let session = self.session(session_id)?;
        Self::require(&session, session.caps.vfs_read, "vfs_read")?;
        session.vfs.list(path)
    }

    pub fn vfs_glob(&self, session_id: &str, pattern: &str) -> Result<Vec<String>> {
        let session = self.session(session_id)?;
        Self::require(&session, session.caps.vfs_read, "vfs_read")?;
        session.vfs.glob(pattern)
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
        session.vfs.snapshot_create(name)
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
        session.vfs.snapshot_rollback(id)
    }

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
        self.inner.wasm.run(
            wasm,
            session.vfs.workspace(),
            args,
            stdin,
            &limits,
            func,
            func_args,
        )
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
        let session = self.session(session_id)?;
        Self::require(&session, session.caps.allow_exec, "allow_exec")?;
        let policy = self.inner.native_policy.read().clone();
        run_native(
            &policy,
            session.vfs.workspace(),
            program,
            args,
            &[],
            timeout_ms,
        )
        .await
    }

    pub async fn http_fetch(&self, session_id: &str, req: HttpRequest) -> Result<HttpResponse> {
        let session = self.session(session_id)?;
        Self::require(&session, session.caps.allow_net, "allow_net")?;
        let policy = self.inner.http_policy.read().clone();
        self.inner.http.fetch(&policy, req).await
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
        self.inner.memory.set(namespace, key, value, tags, ttl_ms)
    }

    pub fn memory_get(&self, session_id: &str, namespace: &str, key: &str) -> Result<MemoryEntry> {
        let session = self.session(session_id)?;
        Self::require(&session, session.caps.allow_memory, "allow_memory")?;
        self.inner.memory.get(namespace, key)
    }

    pub fn memory_delete(&self, session_id: &str, namespace: &str, key: &str) -> Result<bool> {
        let session = self.session(session_id)?;
        Self::require(&session, session.caps.allow_memory, "allow_memory")?;
        self.inner.memory.delete(namespace, key)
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
        Ok(self
            .inner
            .memory
            .publish(topic, payload, Some(session_id.to_string())))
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
        self.inner
            .scheduler
            .submit(session_id, name, priority, deps, payload)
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
            if matches!(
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
