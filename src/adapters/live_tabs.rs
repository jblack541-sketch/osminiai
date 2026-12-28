use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::time::{Duration, Instant};

pub const MAX_LIVE_TABS: usize = 8;
pub const LIVE_TAB_IDLE_MS: u64 = 300_000;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LiveTabInfo {
    pub name: String,
    pub target_id: String,
    pub url: String,
    pub idle_ms: u64,
}

#[derive(Debug, Clone)]
pub struct LiveTabRecord {
    pub name: String,
    pub target_id: String,
    pub page_ws: String,
    pub url: String,
    pub last_used: Instant,
    pub busy: bool,
    pub lease: Duration,
}

#[derive(Debug, Default)]
pub struct LiveTabTable {
    tabs: HashMap<String, LiveTabRecord>,
}

impl LiveTabTable {
    pub fn new() -> Self {
        Self {
            tabs: HashMap::new(),
        }
    }

    pub fn len(&self) -> usize {
        self.tabs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.tabs.is_empty()
    }

    pub fn get(&self, name: &str) -> Option<&LiveTabRecord> {
        self.tabs.get(name)
    }

    pub fn get_mut(&mut self, name: &str) -> Option<&mut LiveTabRecord> {
        self.tabs.get_mut(name)
    }

    pub fn insert(&mut self, record: LiveTabRecord) {
        self.tabs.insert(record.name.clone(), record);
    }

    pub fn remove(&mut self, name: &str) -> Option<LiveTabRecord> {
        self.tabs.remove(name)
    }

    pub fn find_by_url(&self, url: &str) -> Option<&LiveTabRecord> {
        self.tabs
            .values()
            .find(|tab| !tab.busy && urls_match(&tab.url, url))
    }

    pub fn names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.tabs.keys().cloned().collect();
        names.sort();
        names
    }

    pub fn list(&self) -> Vec<LiveTabInfo> {
        let mut out: Vec<LiveTabInfo> = self
            .tabs
            .values()
            .map(|tab| LiveTabInfo {
                name: tab.name.clone(),
                target_id: tab.target_id.clone(),
                url: tab.url.clone(),
                idle_ms: tab.last_used.elapsed().as_millis() as u64,
            })
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out
    }

    pub fn lru_idle_name(&self) -> Option<String> {
        self.tabs
            .values()
            .filter(|tab| !tab.busy)
            .min_by_key(|tab| tab.last_used)
            .map(|tab| tab.name.clone())
    }

    pub fn mru_idle_name(&self) -> Option<String> {
        self.tabs
            .values()
            .filter(|tab| !tab.busy)
            .max_by_key(|tab| tab.last_used)
            .map(|tab| tab.name.clone())
    }

    pub fn evict_if_needed(&mut self) -> Option<LiveTabRecord> {
        if self.tabs.len() < MAX_LIVE_TABS {
            return None;
        }
        let name = self.lru_idle_name()?;
        self.tabs.remove(&name)
    }

    pub fn idle_expired(&self, idle: Duration) -> Vec<String> {
        self.tabs
            .values()
            .filter(|tab| !tab.busy && tab.last_used.elapsed() >= idle)
            .map(|tab| tab.name.clone())
            .collect()
    }

    pub fn has_busy(&self) -> bool {
        self.tabs.values().any(|tab| tab.busy)
    }

    pub fn clear(&mut self) {
        self.tabs.clear();
    }
}

pub fn tab_name_from_args(args: &serde_json::Value, url: Option<&str>) -> Option<String> {
    if let Some(name) = args
        .get("tab")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(name.to_string());
    }
    if args.get("reuse_tab").and_then(|v| v.as_bool()) == Some(true) {
        if let Some(url) = url.filter(|u| !u.is_empty()) {
            return Some(format!("url:{url}"));
        }
        return Some("reuse".into());
    }
    None
}

pub fn force_reload(args: &serde_json::Value) -> bool {
    args.get("force_reload").and_then(|v| v.as_bool()) == Some(true)
}

pub fn keep_live_tab(args: &serde_json::Value) -> bool {
    tab_name_from_args(args, args.get("url").and_then(|v| v.as_str())).is_some()
}

pub fn normalize_url(url: &str) -> String {
    let trimmed = url.trim();
    let without_hash = trimmed.split('#').next().unwrap_or(trimmed);
    if without_hash.len() > 1 {
        without_hash.trim_end_matches('/').to_string()
    } else {
        without_hash.to_string()
    }
}

pub fn urls_match(left: &str, right: &str) -> bool {
    if left.is_empty() || right.is_empty() {
        return false;
    }
    if left == "about:blank"
        || right == "about:blank"
        || left == "data:text/html,"
        || right == "data:text/html,"
    {
        return left == right;
    }
    normalize_url(left) == normalize_url(right)
}

pub fn should_skip_navigate(live: bool, force_reload: bool, current: &str, target: &str) -> bool {
    live && !force_reload && urls_match(current, target)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn record(name: &str, url: &str) -> LiveTabRecord {
        LiveTabRecord {
            name: name.into(),
            target_id: format!("id-{name}"),
            page_ws: format!("ws://127.0.0.1:1/devtools/page/{name}"),
            url: url.into(),
            last_used: Instant::now(),
            busy: false,
            lease: Duration::ZERO,
        }
    }

    #[test]
    fn named_tabs_url_match_and_skip_navigate() {
        assert!(urls_match(
            "https://example.com/app/",
            "https://example.com/app"
        ));
        assert!(!urls_match(
            "https://example.com/a",
            "https://example.com/b"
        ));
        assert!(should_skip_navigate(
            true,
            false,
            "https://example.com/",
            "https://example.com"
        ));
        assert!(!should_skip_navigate(
            true,
            true,
            "https://example.com",
            "https://example.com"
        ));
        assert!(!should_skip_navigate(
            false,
            false,
            "https://example.com",
            "https://example.com"
        ));
        assert_eq!(
            tab_name_from_args(&json!({"tab": "scene"}), Some("https://example.com")).as_deref(),
            Some("scene")
        );
        assert_eq!(
            tab_name_from_args(&json!({"reuse_tab": true}), Some("https://example.com/app"))
                .as_deref(),
            Some("url:https://example.com/app")
        );
        assert!(tab_name_from_args(&json!({}), Some("https://example.com")).is_none());
    }

    #[test]
    fn lru_cap_and_idle_cleanup() {
        let mut table = LiveTabTable::new();
        for i in 0..MAX_LIVE_TABS {
            let mut tab = record(&format!("tab-{i}"), "https://example.com");
            tab.last_used = Instant::now() - Duration::from_millis((MAX_LIVE_TABS - i) as u64 * 10);
            table.insert(tab);
        }
        assert_eq!(table.len(), MAX_LIVE_TABS);
        let evicted = table.evict_if_needed().expect("lru tab");
        assert_eq!(evicted.name, "tab-0");
        assert_eq!(table.len(), MAX_LIVE_TABS - 1);
        assert_eq!(table.mru_idle_name().as_deref(), Some("tab-7"));

        let mut stale = record("old", "https://example.com/old");
        stale.last_used = Instant::now() - Duration::from_secs(400);
        table.insert(stale);
        let expired = table.idle_expired(Duration::from_millis(LIVE_TAB_IDLE_MS));
        assert!(expired.iter().any(|name| name == "old"));
        table.remove("old");
        assert!(table.get("old").is_none());
        assert!(table.get("tab-1").is_some());
        assert!(table.find_by_url("https://example.com/").is_some());
    }
}
