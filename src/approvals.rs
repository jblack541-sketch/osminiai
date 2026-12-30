use crate::error::{OsMiniError, Result};
use parking_lot::{Condvar, Mutex};
use serde::{Deserialize, Serialize};
use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use uuid::Uuid;

const DEFAULT_TIMEOUT_MS: u64 = 60_000;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApprovalConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_timeout")]
    pub timeout_ms: u64,
}

fn default_timeout() -> u64 {
    DEFAULT_TIMEOUT_MS
}

impl Default for ApprovalConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            timeout_ms: DEFAULT_TIMEOUT_MS,
        }
    }
}

impl ApprovalConfig {
    pub fn load(home: &Path) -> Self {
        std::fs::read_to_string(config_path(home))
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, home: &Path) -> Result<()> {
        let path = config_path(home);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, serde_json::to_string_pretty(self)? + "\n")?;
        Ok(())
    }
}

fn config_path(home: &Path) -> PathBuf {
    home.join("approvals.json")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalDecision {
    Allow,
    Deny,
    Undo,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalState {
    Pending,
    Allowed,
    Denied,
    TimedOut,
    Undone,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApprovalRequest {
    pub id: String,
    pub kind: String,
    pub summary: String,
    pub session: Option<String>,
    pub detail: serde_json::Value,
    pub created_ms: u64,
    pub timeout_ms: u64,
    pub state: ApprovalState,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BoundApprovalCheck {
    Pending(String),
    ApprovedConsumed(String),
    DeniedConsumed(String),
    None,
}

struct GateInner {
    config: ApprovalConfig,
    pending: VecDeque<ApprovalRequest>,
    history: VecDeque<ApprovalRequest>,
    consumed_ids: HashSet<String>,
    last_snapshot: Option<(String, String)>,
}

pub struct ApprovalGate {
    home: PathBuf,
    inner: Mutex<GateInner>,
    cv: Condvar,
}

impl ApprovalGate {
    pub fn new(home: PathBuf) -> Self {
        let config = ApprovalConfig::load(&home);
        let consumed_ids = load_consumed_ids(&home);
        Self {
            home,
            inner: Mutex::new(GateInner {
                config,
                pending: VecDeque::new(),
                history: VecDeque::new(),
                consumed_ids,
                last_snapshot: None,
            }),
            cv: Condvar::new(),
        }
    }

    pub fn config(&self) -> ApprovalConfig {
        self.inner.lock().config.clone()
    }

    pub fn set_enabled(&self, enabled: bool) -> Result<ApprovalConfig> {
        let mut inner = self.inner.lock();
        inner.config.enabled = enabled;
        inner.config.save(&self.home)?;
        Ok(inner.config.clone())
    }

    pub fn set_timeout_ms(&self, timeout_ms: u64) -> Result<ApprovalConfig> {
        let mut inner = self.inner.lock();
        inner.config.timeout_ms = timeout_ms.max(200);
        inner.config.save(&self.home)?;
        Ok(inner.config.clone())
    }

    pub fn remember_snapshot(&self, session: &str, snapshot_id: &str) {
        self.inner.lock().last_snapshot = Some((session.to_string(), snapshot_id.to_string()));
    }

    pub fn last_snapshot(&self) -> Option<(String, String)> {
        self.inner.lock().last_snapshot.clone()
    }

    pub fn pending_alert(&self) -> Option<String> {
        self.inner
            .lock()
            .pending
            .front()
            .map(|item| format!("Approve? {}", item.summary))
    }

    pub fn list(&self) -> Vec<ApprovalRequest> {
        let inner = self.inner.lock();
        inner
            .pending
            .iter()
            .cloned()
            .chain(inner.history.iter().rev().take(20).cloned())
            .collect()
    }

    pub fn pending(&self) -> Vec<ApprovalRequest> {
        self.inner.lock().pending.iter().cloned().collect()
    }

    pub fn decision_for(&self, id: &str) -> Option<ApprovalState> {
        let inner = self.inner.lock();
        if let Some(req) = inner.pending.iter().find(|item| item.id == id) {
            return Some(req.state);
        }
        inner
            .history
            .iter()
            .rev()
            .find(|item| item.id == id)
            .map(|item| item.state)
    }

    /// Atomically inspect pending and decided approvals matching `(kind, binding_key)`.
    /// - Pending match -> `Pending(id)` (caller must not enqueue a duplicate).
    /// - Unconsumed `Allowed` match -> marks consumed (single-use), persists to
    ///   `<home>/paid-cloud-approvals.json`, and returns `ApprovedConsumed(id)`.
    /// - Unconsumed `Denied` match -> marks consumed so a later fresh ask can re-request,
    ///   and returns `DeniedConsumed(id)`.
    /// - Otherwise -> `None`.
    pub fn check_and_consume_bound_approval(
        &self,
        kind: &str,
        binding_key: &str,
    ) -> BoundApprovalCheck {
        let mut inner = self.inner.lock();
        if let Some(req) = inner.pending.iter().find(|item| {
            item.kind == kind
                && item
                    .detail
                    .get("binding_key")
                    .and_then(|v| v.as_str())
                    == Some(binding_key)
        }) {
            return BoundApprovalCheck::Pending(req.id.clone());
        }
        let decided = inner
            .history
            .iter()
            .rev()
            .find(|item| {
                item.kind == kind
                    && item
                        .detail
                        .get("binding_key")
                        .and_then(|v| v.as_str())
                        == Some(binding_key)
            })
            .map(|item| (item.id.clone(), item.state));
        if let Some((id, state)) = decided {
            if inner.consumed_ids.contains(&id) {
                return BoundApprovalCheck::None;
            }
            match state {
                ApprovalState::Allowed => {
                    inner.consumed_ids.insert(id.clone());
                    save_consumed_ids(&self.home, &inner.consumed_ids);
                    return BoundApprovalCheck::ApprovedConsumed(id);
                }
                ApprovalState::Denied => {
                    inner.consumed_ids.insert(id.clone());
                    save_consumed_ids(&self.home, &inner.consumed_ids);
                    return BoundApprovalCheck::DeniedConsumed(id);
                }
                ApprovalState::Pending | ApprovalState::TimedOut | ApprovalState::Undone => {}
            }
        }
        BoundApprovalCheck::None
    }

    /// Enqueue a pending approval request without blocking the caller.
    /// Used for explicit per-job gates (such as paid cloud AI) that must always
    /// require owner approval regardless of whether routine workspace approvals
    /// are enabled.
    pub fn enqueue_pending(
        &self,
        kind: &str,
        summary: &str,
        session: Option<&str>,
        detail: serde_json::Value,
    ) -> Result<ApprovalRequest> {
        let timeout_ms = self.inner.lock().config.timeout_ms;
        let id = format!("appr-{}", &Uuid::new_v4().to_string()[..8]);
        let request = ApprovalRequest {
            id,
            kind: kind.to_string(),
            summary: crate::secrets::Store::load(&self.home)?.text(summary),
            session: session
                .map(|s| crate::secrets::Store::load(&self.home).map(|store| store.text(s)))
                .transpose()?,
            detail: crate::secrets::scrub(&self.home, detail),
            created_ms: now_ms(),
            timeout_ms,
            state: ApprovalState::Pending,
        };
        {
            let mut inner = self.inner.lock();
            inner.pending.push_back(request.clone());
        }
        self.cv.notify_all();
        Ok(request)
    }

    pub fn require(
        &self,
        kind: &str,
        summary: &str,
        session: Option<&str>,
        detail: serde_json::Value,
    ) -> Result<ApprovalDecision> {
        let (enabled, timeout_ms) = {
            let inner = self.inner.lock();
            (inner.config.enabled, inner.config.timeout_ms)
        };
        if !enabled {
            return Ok(ApprovalDecision::Allow);
        }
        let id = format!("appr-{}", &Uuid::new_v4().to_string()[..8]);
        let request = ApprovalRequest {
            id: id.clone(),
            kind: kind.to_string(),
            summary: crate::secrets::Store::load(&self.home)?.text(summary),
            session: session
                .map(|s| crate::secrets::Store::load(&self.home).map(|store| store.text(s)))
                .transpose()?,
            detail: crate::secrets::scrub(&self.home, detail),
            created_ms: now_ms(),
            timeout_ms,
            state: ApprovalState::Pending,
        };
        {
            let mut inner = self.inner.lock();
            inner.pending.push_back(request);
        }
        self.cv.notify_all();
        let deadline = Instant::now() + Duration::from_millis(timeout_ms.max(200));
        loop {
            let mut inner = self.inner.lock();
            if let Some(done) = inner.history.iter().rev().find(|item| item.id == id) {
                return match done.state {
                    ApprovalState::Allowed => Ok(ApprovalDecision::Allow),
                    ApprovalState::Undone => Ok(ApprovalDecision::Undo),
                    ApprovalState::Denied | ApprovalState::TimedOut => Err(OsMiniError::Permission(
                        format!("this action was not approved: {}", done.summary),
                    )),
                    ApprovalState::Pending => continue,
                };
            }
            let now = Instant::now();
            if now >= deadline {
                if let Some(pos) = inner.pending.iter().position(|item| item.id == id) {
                    let mut item = inner.pending.remove(pos).unwrap();
                    item.state = ApprovalState::TimedOut;
                    inner.history.push_back(item);
                }
                return Err(OsMiniError::Timeout(timeout_ms));
            }
            self.cv
                .wait_for(&mut inner, deadline.saturating_duration_since(now));
        }
    }

    pub fn decide(&self, id: &str, decision: ApprovalDecision) -> Result<ApprovalRequest> {
        let mut inner = self.inner.lock();
        let pos = inner
            .pending
            .iter()
            .position(|item| item.id == id)
            .ok_or_else(|| OsMiniError::NotFound(format!("approval {id}")))?;
        let mut item = inner.pending.remove(pos).unwrap();
        item.state = match decision {
            ApprovalDecision::Allow => ApprovalState::Allowed,
            ApprovalDecision::Deny => ApprovalState::Denied,
            ApprovalDecision::Undo => ApprovalState::Undone,
        };
        inner.history.push_back(item.clone());
        self.cv.notify_all();
        Ok(item)
    }

    pub fn decide_latest(&self, decision: ApprovalDecision) -> Result<ApprovalRequest> {
        let id = self
            .inner
            .lock()
            .pending
            .back()
            .map(|item| item.id.clone())
            .ok_or_else(|| OsMiniError::NotFound("no approval is waiting".into()))?;
        self.decide(&id, decision)
    }
}

pub fn path_looks_outside_workspace(path: &str) -> bool {
    let trimmed = path.trim();
    trimmed.starts_with('/')
        || trimmed.starts_with('\\')
        || trimmed.contains("..")
        || crate::mounts::MountTable::is_mount_path(trimmed)
        || trimmed.chars().nth(1) == Some(':')
}

fn paid_approvals_path(home: &Path) -> PathBuf {
    home.join("paid-cloud-approvals.json")
}

fn load_consumed_ids(home: &Path) -> HashSet<String> {
    std::fs::read_to_string(paid_approvals_path(home))
        .ok()
        .and_then(|raw| serde_json::from_str::<Vec<String>>(&raw).ok())
        .map(|ids| ids.into_iter().collect())
        .unwrap_or_default()
}

fn save_consumed_ids(home: &Path, ids: &HashSet<String>) {
    let path = paid_approvals_path(home);
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let mut sorted: Vec<&String> = ids.iter().collect();
    sorted.sort();
    if sorted.len() > 200 {
        let keep_from = sorted.len() - 200;
        sorted = sorted[keep_from..].to_vec();
    }
    if let Ok(json) = serde_json::to_string_pretty(&sorted) {
        let _ = std::fs::write(path, json + "\n");
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::thread;
    use std::time::Duration;

    #[test]
    fn gate_off_allows_immediately() {
        let dir = tempfile::tempdir().unwrap();
        let gate = ApprovalGate::new(dir.path().to_path_buf());
        let decision = gate
            .require("delete", "Delete notes.txt", Some("default"), json!({}))
            .unwrap();
        assert_eq!(decision, ApprovalDecision::Allow);
        assert!(gate.pending().is_empty());
    }

    #[test]
    fn allow_deny_and_timeout_lifecycle() {
        let dir = tempfile::tempdir().unwrap();
        let shared = std::sync::Arc::new(ApprovalGate::new(dir.path().to_path_buf()));
        shared.set_enabled(true).unwrap();
        shared.set_timeout_ms(1_500).unwrap();
        let waiter = shared.clone();
        let handle = thread::spawn(move || {
            waiter.require("delete", "Delete 3 files", Some("default"), json!({ "count": 3 }))
        });
        thread::sleep(Duration::from_millis(80));
        let pending = shared.pending();
        assert_eq!(pending.len(), 1);
        assert!(shared.pending_alert().unwrap().contains("Delete 3 files"));
        shared
            .decide(&pending[0].id, ApprovalDecision::Allow)
            .unwrap();
        assert_eq!(handle.join().unwrap().unwrap(), ApprovalDecision::Allow);

        let waiter = shared.clone();
        let handle = thread::spawn(move || {
            waiter.require("install", "Install ffmpeg", None, json!({}))
        });
        thread::sleep(Duration::from_millis(80));
        shared.decide_latest(ApprovalDecision::Deny).unwrap();
        assert!(handle.join().unwrap().is_err());

        shared.set_timeout_ms(250).unwrap();
        let err = shared
            .require("write", "Write outside the workspace", Some("default"), json!({}))
            .unwrap_err();
        assert!(err.to_string().contains("timeout") || err.to_string().contains("not approved"));
    }
}
