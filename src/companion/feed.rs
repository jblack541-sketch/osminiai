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

fn clean(s: &str, max: usize, mark_truncation: bool) -> String {
    let mut result = String::new();
    let mut space = false;
    let mut left = max;
    for c in s.chars() {
        if c.is_control() || c.is_whitespace() {
            space = !result.is_empty();
            continue;
        }
        if left <= usize::from(space) {
            if mark_truncation && max > 0 {
                let marked = |s: &str| s.ends_with('…') || s.ends_with("...");
                if !space || (left == 0 && !marked(&result)) {
                    if let Some(boundary) = result.rfind(' ') {
                        result.truncate(boundary);
                    } else if !marked(&result) {
                        result.pop();
                    }
                }
                if !marked(&result) {
                    result.push('…');
                }
            }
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
    pub(super) agent: String,
    pub(super) message: String,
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
pub(super) struct Feed {
    active: Vec<Entry>,
    recent: Vec<Value>,
}
impl Feed {
    pub fn history(&self, muted: &[String]) -> Vec<Value> {
        self.recent
            .iter()
            .cloned()
            .map(|mut row| {
                row["muted"] = json!(muted.iter().any(|name| row["key"] == *name));
                row
            })
            .collect()
    }

    pub fn clear_agent(&mut self, name: &str) {
        self.silence(name);
        self.recent.retain(|row| row["key"] != name);
    }

    pub fn silence(&mut self, name: &str) {
        self.active.retain(|entry| entry.agent != name);
    }

    pub fn live(&mut self) -> &[Entry] {
        let t = Instant::now();
        self.active.retain(|e| e.end > t);
        &self.active
    }
    #[cfg(test)]
    fn apply(&mut self, input: Value) -> Result<Option<(String, Value, bool)>, String> {
        self.receive(input, "local", &[])
    }

    pub fn receive(
        &mut self,
        input: Value,
        source: &str,
        muted: &[String],
    ) -> Result<Option<(String, Value, bool)>, String> {
        let report: Report = serde_json::from_value(input).map_err(|e| e.to_string())?;
        let agent = clean(report.agent.as_deref().unwrap_or_default(), 40, false);
        let message = [Some(report.message), report.thinking, report.summary]
            .into_iter()
            .flatten()
            .map(|s| clean(&s, 240, true))
            .find(|s| !s.is_empty())
            .unwrap_or_default();
        if !report.clear && message.is_empty() {
            return Err("message is required and must not be blank".into());
        }
        self.live();
        if report.clear && agent.is_empty() {
            *self = Self::default();
        } else {
            self.clear_agent(&agent);
        }
        if report.clear {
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
        let mut row = entry.value();
        row.as_object_mut().unwrap().remove("expires_in_secs");
        row["key"] = json!(entry.agent);
        row["source"] = json!(source);
        self.recent.insert(0, row);
        self.recent.truncate(20);
        if entry.state == State::Idle || muted.contains(&entry.agent) {
            return Ok(None);
        }
        let result = (entry.line(), entry.value(), entry.error());
        self.active.insert(0, entry);
        self.active.truncate(16);
        Ok(Some(result))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_survives_expiration_and_tracks_distinct_agents() {
        let mut feed = Feed::default();
        for i in 0..21 {
            feed.apply(json!({"agent":i.to_string(),"message":"running"}))
                .unwrap();
        }
        feed.receive(json!({"agent":"1","message":"new"}), "remote 10.0.0.1", &[])
            .unwrap();
        feed.active[0].end = Instant::now();
        assert_eq!(feed.live()[0].agent, "20");
        let history = feed.history(&[]);
        assert_eq!(history.len(), 20);
        assert_eq!(history[0]["source"], "remote 10.0.0.1");
        assert_eq!(history[0]["message"], "new");
        assert_eq!(history[1]["source"], "local");
        assert_eq!(history[19]["agent"], "2");
    }

    #[test]
    fn clearing_unnamed_row_preserves_named_agents() {
        let mut feed = Feed::default();
        feed.apply(json!({"message":"one"})).unwrap();
        feed.apply(json!({"agent":"two","message":"two"})).unwrap();
        feed.clear_agent("");
        assert_eq!(feed.live().len(), 1);
        assert_eq!(feed.history(&[])[0]["agent"], "two");
    }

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
    fn truncated_message_ends_at_a_word() {
        assert_eq!(clean("one two three", 10, true), "one two…");
        assert_eq!(clean("one two three", 8, true), "one two…");
        assert_eq!(clean("one… two three", 7, true), "one…");
        assert_eq!(clean("one... two three", 8, true), "one...");
    }

    #[test]
    fn fitting_message_is_unchanged() {
        assert_eq!(clean("one two", 7, true), "one two");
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
