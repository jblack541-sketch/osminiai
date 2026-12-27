use crate::error::{OsMiniError, Result};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap};
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::sync::Notify;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    Pending,
    Running,
    Succeeded,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Task {
    pub id: String,
    pub session_id: String,
    pub name: String,
    pub priority: i32,
    pub deps: Vec<String>,
    pub payload: Value,
    pub status: TaskStatus,
    pub result: Option<Value>,
    pub error: Option<String>,
    pub created_ms: u64,
    pub started_ms: Option<u64>,
    pub finished_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub runs: Vec<Value>,
}

#[derive(Clone)]
struct Queued {
    priority: i32,
    created_ms: u64,
    id: String,
}

impl From<&Task> for Queued {
    fn from(t: &Task) -> Self {
        Self {
            priority: t.priority,
            created_ms: t.created_ms,
            id: t.id.clone(),
        }
    }
}

impl PartialEq for Queued {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}
impl Eq for Queued {}
impl PartialOrd for Queued {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Queued {
    fn cmp(&self, other: &Self) -> Ordering {
        self.priority
            .cmp(&other.priority)
            .then_with(|| other.created_ms.cmp(&self.created_ms))
    }
}

pub struct Scheduler {
    tasks: Mutex<HashMap<String, Task>>,
    queue: Mutex<BinaryHeap<Queued>>,
    pub(crate) notify: Arc<Notify>,
    home: Option<std::path::PathBuf>,
    lease: Mutex<Option<std::fs::File>>,
    cancelled: Mutex<HashMap<String, Arc<AtomicBool>>>,
}

impl Scheduler {
    pub fn new() -> Self {
        Self {
            tasks: Mutex::new(HashMap::new()),
            queue: Mutex::new(BinaryHeap::new()),
            notify: Arc::new(Notify::new()),
            home: None,
            lease: Mutex::new(None),
            cancelled: Mutex::new(HashMap::new()),
        }
    }

    pub(crate) fn open(home: &std::path::Path) -> Result<Self> {
        let s = Self {
            home: Some(home.to_owned()),
            ..Self::new()
        };
        let path = home.join("schedules.json");
        if path.try_exists()? {
            s.lock_store()?;
            let saved: Vec<Task> = serde_json::from_slice(&std::fs::read(path)?)?;
            for mut task in saved {
                if task.status != TaskStatus::Cancelled {
                    task.status = TaskStatus::Pending;
                    s.queue.lock().push(Queued::from(&task));
                }
                s.tasks.lock().insert(task.id.clone(), task);
            }
        }
        Ok(s)
    }

    fn lock_store(&self) -> Result<()> {
        use crate::adapters::profile::{open_lock_file, try_lock_file};
        let Some(home) = &self.home else {
            return Ok(());
        };
        let mut lease = self.lease.lock();
        if lease.is_none() {
            let file = open_lock_file(&home.join("schedules.lock"))?;
            if !try_lock_file(&file)? {
                return Err(OsMiniError::Conflict("scheduler busy".into()));
            }
            *lease = Some(file);
        }
        Ok(())
    }

    fn persist(&self, tasks: &HashMap<String, Task>) -> Result<()> {
        if let Some(home) = &self.home {
            self.lock_store()?;
            let jobs: Vec<_> = tasks.values().filter(|t| t.next_ms.is_some()).collect();
            crate::host::save(&home.join("schedules.json"), &jobs)?;
        }
        Ok(())
    }

    pub fn submit(
        &self,
        session_id: &str,
        name: &str,
        priority: i32,
        deps: Vec<String>,
        payload: Value,
    ) -> Result<Task> {
        for dep in &deps {
            if !self.tasks.lock().contains_key(dep) {
                return Err(OsMiniError::NotFound(format!("dependency {dep}")));
            }
        }
        let next_ms = payload
            .get("schedule")
            .map(|v| crate::schedule::next(v, now_ms()))
            .transpose()?;
        if next_ms.is_some() && !deps.is_empty() {
            return Err(OsMiniError::Invalid(
                "recurring jobs cannot have dependencies".into(),
            ));
        }
        let task = Task {
            next_ms,
            runs: Vec::new(),
            id: Uuid::new_v4().to_string(),
            session_id: session_id.to_string(),
            name: name.to_string(),
            priority,
            deps,
            payload,
            status: TaskStatus::Pending,
            result: None,
            error: None,
            created_ms: now_ms(),
            started_ms: None,
            finished_ms: None,
        };
        self.cancelled
            .lock()
            .insert(task.id.clone(), Arc::new(AtomicBool::new(false)));
        {
            let mut tasks = self.tasks.lock();
            tasks.insert(task.id.clone(), task.clone());
            if next_ms.is_some() {
                if let Err(e) = self.persist(&tasks) {
                    tasks.remove(&task.id);
                    return Err(e);
                }
            }
        }
        self.queue.lock().push(Queued {
            priority: task.priority,
            created_ms: task.created_ms,
            id: task.id.clone(),
        });
        self.notify.notify_waiters();
        Ok(task)
    }

    pub fn status(&self, id: &str) -> Result<Task> {
        self.tasks
            .lock()
            .get(id)
            .cloned()
            .ok_or_else(|| OsMiniError::NotFound(format!("task {id}")))
    }

    pub fn list(&self, session_id: Option<&str>) -> Vec<Task> {
        let mut tasks: Vec<Task> = self
            .tasks
            .lock()
            .values()
            .filter(|t| session_id.map(|s| t.session_id == s).unwrap_or(true))
            .cloned()
            .collect();
        tasks.sort_by_key(|t| t.created_ms);
        tasks
    }

    pub fn cancel(&self, id: &str) -> Result<Task> {
        if let Some(flag) = self.cancelled.lock().get(id) {
            flag.store(true, AtomicOrdering::SeqCst);
        }
        let mut tasks = self.tasks.lock();
        let task = tasks
            .get_mut(id)
            .ok_or_else(|| OsMiniError::NotFound(format!("task {id}")))?;
        if matches!(task.status, TaskStatus::Pending | TaskStatus::Running) {
            task.status = TaskStatus::Cancelled;
            task.finished_ms = Some(now_ms());
            task.error = Some("cancelled".into());
        }
        let result = task.clone();
        if result.next_ms.is_some() {
            self.persist(&tasks)?
        }
        self.notify.notify_waiters();
        Ok(result)
    }

    pub fn is_cancelled(&self, id: &str) -> bool {
        self.cancelled
            .lock()
            .get(id)
            .map(|f| f.load(AtomicOrdering::SeqCst))
            .unwrap_or(false)
    }

    pub async fn next_ready(&self) -> Task {
        loop {
            if let Some(task) = self.take_ready() {
                return task;
            }
            let _ = tokio::time::timeout(
                std::time::Duration::from_millis(250),
                self.notify.notified(),
            )
            .await;
        }
    }

    pub(crate) fn take_ready(&self) -> Option<Task> {
        let mut queue = self.queue.lock();
        let mut skipped = Vec::new();
        let mut chosen = None;
        while let Some(item) = queue.pop() {
            let tasks = self.tasks.lock();
            let Some(task) = tasks.get(&item.id) else {
                continue;
            };
            if task.status == TaskStatus::Cancelled {
                continue;
            }
            if task.status != TaskStatus::Pending {
                continue;
            }
            if task.next_ms.is_some_and(|due| due > now_ms()) {
                skipped.push(item);
                continue;
            }
            let deps_ok = task.deps.iter().all(|d| {
                tasks
                    .get(d)
                    .map(|t| t.status == TaskStatus::Succeeded)
                    .unwrap_or(false)
            });
            let deps_failed = task.deps.iter().any(|d| {
                tasks
                    .get(d)
                    .map(|t| matches!(t.status, TaskStatus::Failed | TaskStatus::Cancelled))
                    .unwrap_or(true)
            });
            drop(tasks);
            if deps_failed {
                self.finish(
                    &item.id,
                    TaskStatus::Failed,
                    None,
                    Some("dependency failed".into()),
                );
                continue;
            }
            if deps_ok {
                chosen = Some(item.id.clone());
                break;
            } else {
                skipped.push(item);
            }
        }
        for item in skipped {
            queue.push(item);
        }
        drop(queue);
        chosen.and_then(|id| {
            let mut tasks = self.tasks.lock();
            let task = tasks.get_mut(&id)?;
            if task.status != TaskStatus::Pending {
                return None;
            }
            task.status = TaskStatus::Running;
            task.started_ms = Some(now_ms());
            Some(task.clone())
        })
    }

    pub fn finish(
        &self,
        id: &str,
        status: TaskStatus,
        result: Option<Value>,
        error: Option<String>,
    ) {
        let mut tasks = self.tasks.lock();
        if let Some(task) = tasks.get_mut(id) {
            if task.status == TaskStatus::Cancelled {
                return;
            }
            task.status = status;
            task.result = result;
            task.error = error;
            let now = now_ms();
            task.finished_ms = Some(now);
            if task.next_ms.is_some() {
                task.runs.push(serde_json::json!({"started_ms":task.started_ms,"finished_ms":now,"status":status,"result":task.result,"error":task.error}));
                if task.runs.len() > 16 {
                    task.runs.remove(0);
                }
                task.next_ms = crate::schedule::next(&task.payload["schedule"], now).ok();
                task.status = TaskStatus::Pending;
                let item = Queued::from(&*task);
                if let Err(e) = self.persist(&tasks) {
                    let task = tasks.get_mut(id).unwrap();
                    task.status = TaskStatus::Failed;
                    task.error = Some(e.to_string());
                } else {
                    drop(tasks);
                    self.queue.lock().push(item);
                }
            }
        }
        self.notify.notify_waiters();
    }

    pub fn requeue_waiters(&self) {
        self.notify.notify_waiters();
    }
}

impl Default for Scheduler {
    fn default() -> Self {
        Self::new()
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

    #[tokio::test]
    async fn priority_and_deps() {
        let sched = Scheduler::new();
        let low = sched
            .submit("s", "low", 1, vec![], json!({"n": 1}))
            .unwrap();
        let high = sched
            .submit("s", "high", 10, vec![], json!({"n": 2}))
            .unwrap();
        let first = sched.next_ready().await;
        assert_eq!(first.id, high.id);
        sched.finish(&first.id, TaskStatus::Succeeded, Some(json!(true)), None);
        let second = sched.next_ready().await;
        assert_eq!(second.id, low.id);
        sched.finish(&second.id, TaskStatus::Succeeded, Some(json!(true)), None);

        let parent = sched.submit("s", "parent", 1, vec![], json!({})).unwrap();
        let child = sched
            .submit("s", "child", 5, vec![parent.id.clone()], json!({}))
            .unwrap();
        let ready = sched.next_ready().await;
        assert_eq!(ready.id, parent.id);
        sched.finish(&parent.id, TaskStatus::Succeeded, Some(json!(1)), None);
        let ready = sched.next_ready().await;
        assert_eq!(ready.id, child.id);
    }
}
