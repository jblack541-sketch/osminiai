use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, fs, path::Path, time::Duration};

#[derive(Default, Serialize, Deserialize)]
struct Burst {
    failures: Vec<i64>,
    until: i64,
    delay: i64,
    error: String,
}

#[derive(Default)]
pub(crate) struct Backoff(Mutex<HashMap<String, Burst>>);

enum Event {
    Check,
    Reset,
    InstantFailure(String),
}

impl Backoff {
    pub fn check(&self, home: &Path, key: &str) -> crate::Result<()> {
        self.access(
            home,
            key,
            Event::Check,
            chrono::Utc::now().timestamp_millis(),
        )
    }
    pub fn finish(
        &self,
        home: &Path,
        key: &str,
        elapsed: Duration,
        error: Option<&crate::OsMiniError>,
    ) {
        let failure = error
            .filter(|_| elapsed < Duration::from_millis(20))
            .map(|e| crate::usage_log::diagnostic(&e.to_string()));
        let _ = self.access(
            home,
            key,
            failure.map_or(Event::Reset, Event::InstantFailure),
            chrono::Utc::now().timestamp_millis(),
        );
    }

    // Lock only during state transactions. Keep operating in memory on read-only homes.
    fn access(&self, home: &Path, key: &str, outcome: Event, now: i64) -> crate::Result<()> {
        let mut state = self.0.lock();
        let path = home.join("adapter_backoff.json");
        let mut lock = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(home.join("adapter_backoff.lock"))
            .ok()
            .map(fd_lock::RwLock::new);
        let guard = lock.as_mut().and_then(|l| l.write().ok());
        if guard.is_some() {
            if let Ok(bytes) = fs::read(&path) {
                if let Ok(saved) = serde_json::from_slice(&bytes) {
                    *state = saved;
                }
            }
        }
        state.retain(|_, b| {
            b.until <= now + 30000
                && (b.until >= now - 30000 || b.failures.last().is_some_and(|t| *t >= now - 30000))
        });
        match outcome {
            Event::Check => {
                if let Some(b) = state.get(key).filter(|b| b.until > now) {
                    let seconds = (b.until - now + 999) / 1000;
                    return Err(crate::OsMiniError::Other(format!(
                        "Adapter cooldown: retry in {seconds}s. A successful run resets backoff. Last error: {}",
                        b.error
                    )));
                }
                return Ok(());
            }
            Event::Reset => {
                if state.remove(key).is_none() {
                    return Ok(());
                }
            }
            Event::InstantFailure(error) => {
                let b = state.entry(key.into()).or_default();
                b.failures.retain(|t| *t >= now - 30000 && *t <= now);
                b.failures.push(now);
                b.error = error;
                if b.failures.len() >= 5 || b.delay > 0 {
                    b.delay = b.delay.saturating_mul(2).clamp(2, 30);
                    b.until = now + b.delay * 1000;
                    b.failures.clear();
                }
            }
        }
        if guard.is_some() {
            let _ = crate::host::save(&path, &*state);
        }
        Ok(())
    }
}

#[test]
fn cooldown_and_reset() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let b = Backoff::default();
    let mut now = 100000;
    let fail = || Event::InstantFailure("bad input".into());
    for _ in 0..4 {
        b.access(home, "a", fail(), now).unwrap();
    }
    b.access(home, "a", Event::Check, now).unwrap();
    for delay in [2, 4, 8, 16, 30, 30] {
        b.access(home, "a", fail(), now).unwrap();
        let e = Backoff::default()
            .access(home, "a", Event::Check, now)
            .unwrap_err()
            .to_string();
        assert!(e.contains("bad input") && e.contains(&format!("in {delay}s")));
        b.access(home, "b", Event::Check, now).unwrap();
        now += delay * 1000;
        b.access(home, "a", Event::Check, now).unwrap();
    }
    b.access(home, "a", Event::Reset, now).unwrap();
    b.access(home, "a", fail(), now).unwrap();
    b.access(home, "a", Event::Check, now).unwrap();
}

#[test]
fn slow_failure_and_success_break_streak() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let b = Backoff::default();
    let err = crate::OsMiniError::Other("failed".into());
    for (ms, error) in [(20, Some(&err)), (1, None)] {
        for _ in 0..4 {
            b.finish(home, "tool", Duration::from_millis(19), Some(&err));
        }
        b.check(home, "tool").unwrap();
        b.finish(home, "tool", Duration::from_millis(ms), error);
    }
    for _ in 0..5 {
        b.finish(home, "tool", Duration::from_millis(19), Some(&err));
    }
    assert!(b.check(home, "tool").is_err());
    b.finish(home, "tool", Duration::ZERO, None);
    b.check(home, "tool").unwrap();
}
