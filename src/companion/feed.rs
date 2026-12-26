use super::discovery::now;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::time::{Duration, Instant};

#[derive(Deserialize, Serialize, Default, PartialEq)]
#[serde(rename_all = "lowercase")]
enum State {
    #[default]
    Working,
    Done,
    Error,
    Idle,
}
#[derive(Deserialize, Default)]
#[serde(default)]
struct Report {
    agent: Option<String>,
    message: String,
    thinking: Option<String>,
    summary: Option<String>,
    state: State,
    ttl_secs: Option<u64>,
    clear: bool,
}

fn clean(s: &str, max: usize) -> String {
    let mut result = String::new();
    let mut space = false;
    let mut left = max;
    for c in s.chars() {
        if c.is_control() || c.is_whitespace() {
            space = !result.is_empty();
            continue;
        }
        if left <= usize::from(space) {
            break;
        }
        if space {
            result.push(' ');
            left -= 1;
            space = false
        }
        result.push(c);
        left -= 1;
    }
    result
}

pub(super) struct Entry {
    agent: String,
    message: String,
    state: State,
    updated: u64,
    pub start: Instant,
    end: Instant,
}
impl Entry {
    pub fn line(&self) -> String {
        if self.agent.is_empty() {
            self.message.clone()
        } else {
            format!("{}: {}", self.agent, self.message)
        }
    }
    pub fn working(&self) -> bool {
        self.state == State::Working
    }
    pub fn error(&self) -> bool {
        self.state == State::Error
    }
    pub fn value(&self) -> Value {
        let remaining = self.end.saturating_duration_since(Instant::now());
        json!({
            "agent": if self.agent.is_empty() { "External Agent" } else { &self.agent },
            "message": self.message,
            "state": self.state,
            "updated_at": self.updated,
            "expires_in_secs": remaining.as_nanos().div_ceil(1_000_000_000) as u64
        })
    }
}

// Newest first. A small ordered list also resolves ties within one second.
#[derive(Default)]
pub(super) struct Feed(Vec<Entry>);
impl Feed {
    pub fn live(&mut self) -> &[Entry] {
        let t = Instant::now();
        self.0.retain(|e| e.end > t);
        &self.0
    }
    pub fn apply(&mut self, input: Value) -> Result<Option<(String, Value, bool)>, String> {
        let report: Report = serde_json::from_value(input).map_err(|e| e.to_string())?;
        let agent = clean(report.agent.as_deref().unwrap_or_default(), 40);
        let message = [Some(report.message), report.thinking, report.summary]
            .into_iter()
            .flatten()
            .map(|s| clean(&s, 240))
            .find(|s| !s.is_empty())
            .unwrap_or_default();
        if !report.clear && message.is_empty() {
            return Err("message is required and must not be blank".into());
        }
        self.live();
        self.0
            .retain(|e| e.agent != agent && !(report.clear && agent.is_empty()));
        if report.clear || report.state == State::Idle {
            return Ok(None);
        }
        let ttl = report
            .ttl_secs
            .unwrap_or(if report.state == State::Working {
                45
            } else {
                15
            })
            .clamp(1, 3600);
        let start = Instant::now();
        let entry = Entry {
            agent,
            message,
            state: report.state,
            start,
            end: start + Duration::from_secs(ttl),
            updated: now(),
        };
        let result = (entry.line(), entry.value(), entry.error());
        self.0.insert(0, entry);
        self.0.truncate(16);
        Ok(Some(result))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn message_fallbacks() {
        let mut feed = Feed::default();
        feed.apply(json!({"message":" ", "thinking":"Working", "summary":"Other"}))
            .unwrap();
        assert_eq!(feed.live()[0].message, "Working");
        feed.apply(json!({"summary":"Finished"})).unwrap();
        assert_eq!(feed.live()[0].message, "Finished");
        assert!(feed.apply(json!({"thinking":" "})).is_err());
    }

    #[test]
    fn bounded_and_unicode_safe() {
        let mut feed = Feed::default();
        for i in 0..17 {
            feed.apply(json!({"agent":i.to_string(),"message":"界".repeat(250)}))
                .unwrap();
        }
        assert_eq!(feed.live().len(), 16);
        assert_eq!(feed.live()[15].agent, "1");
        assert_eq!(feed.live()[0].message.chars().count(), 240);
        feed.apply(json!({"agent":"1","message":"new"})).unwrap();
        assert_eq!(feed.live()[0].line(), "1: new");
        feed.apply(json!({"agent":"1","clear":true})).unwrap();
        assert_eq!(feed.live().len(), 15);
        assert_eq!(feed.live()[0].agent, "16");
    }
}
