use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::sync::broadcast;

const MAX_EVENTS: usize = 500;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActivityEvent {
    pub id: u64,
    pub timestamp_ms: u64,
    pub kind: String,
    pub session: Option<String>,
    pub message: String,
    pub detail: Value,
}

pub struct ActivityLog {
    next_id: AtomicU64,
    events: Mutex<VecDeque<ActivityEvent>>,
    tx: broadcast::Sender<ActivityEvent>,
}

impl ActivityLog {
    pub fn new() -> Self {
        let (tx, _) = broadcast::channel(256);
        Self {
            next_id: AtomicU64::new(1),
            events: Mutex::new(VecDeque::with_capacity(MAX_EVENTS)),
            tx,
        }
    }

    pub fn record(
        &self,
        kind: impl Into<String>,
        session: Option<String>,
        message: impl Into<String>,
        detail: Value,
    ) -> ActivityEvent {
        let event = ActivityEvent {
            id: self.next_id.fetch_add(1, Ordering::Relaxed),
            timestamp_ms: now_ms(),
            kind: kind.into(),
            session,
            message: message.into(),
            detail,
        };
        {
            let mut events = self.events.lock();
            if events.len() >= MAX_EVENTS {
                events.pop_front();
            }
            events.push_back(event.clone());
        }
        let _ = self.tx.send(event.clone());
        event
    }

    pub fn recent(&self, limit: usize) -> Vec<ActivityEvent> {
        let events = self.events.lock();
        let skip = events.len().saturating_sub(limit);
        events.iter().skip(skip).cloned().collect()
    }

    pub(crate) fn native_recent(&self, limit: usize) -> Vec<ActivityEvent> {
        let events = self.events.lock();
        let mut recent: Vec<_> = events.iter().rev()
            .filter(|event| event.kind != "companion_status")
            .take(limit).cloned().collect();
        recent.reverse();
        recent
    }

    pub fn subscribe(&self) -> broadcast::Receiver<ActivityEvent> {
        self.tx.subscribe()
    }
}

impl Default for ActivityLog {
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

    #[test]
    fn ring_keeps_latest_events() {
        let log = ActivityLog::new();
        for i in 0..3 {
            log.record("demo", None, format!("step {i}"), json!({ "i": i }));
        }
        let recent = log.recent(2);
        assert_eq!(recent.len(), 2);
        assert_eq!(recent[0].message, "step 1");
        assert_eq!(recent[1].message, "step 2");
    }
}
