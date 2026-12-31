//! Watch screen backend: a read-only view of what every agent is doing.
//!
//! Keeps a small in-memory record per local agent (current task, plain-language
//! steps, last error, last browser picture) and combines it with saved chats,
//! pending approvals, Team bots and connected-app runs. Nothing here grants new
//! permissions: the only actions are Stop (local agents and connected-app runs)
//! and the existing approval Allow/Deny routes used by the chat.

use crate::dashboard::DashboardState;
use axum::{
    extract::{Path, Query, State},
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use parking_lot::Mutex;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const MAX_STEPS: usize = 60;
const MAX_FRAME_BYTES: usize = 3 * 1024 * 1024;
const FRAME_MIN_GAP: Duration = Duration::from_millis(1000);
const RECENT_BROWSER_USE: Duration = Duration::from_secs(600);

tokio::task_local! {
    /// Agent id of the local agent whose tool is running on this task.
    static CURRENT_AGENT: String;
}

#[derive(Default)]
struct AgentLive {
    busy: usize,
    task: String,
    task_started_ms: u64,
    steps: Vec<Value>,
    last_error: Option<String>,
    last_error_ms: u64,
    stopped_ms: u64,
    finished_ms: u64,
    cancel: Option<Arc<AtomicBool>>,
    browser_used: Option<Instant>,
    browser_url: String,
    browser_tab: Option<String>,
    frame: Option<Arc<Vec<u8>>>,
    frame_mime: &'static str,
    frame_ms: u64,
    frame_checked: Option<Instant>,
}

#[derive(Default)]
struct WatchState {
    agents: HashMap<String, AgentLive>,
    desktop_frame: Option<(Arc<Vec<u8>>, &'static str, u64)>,
    desktop_used: Option<Instant>,
}

fn state() -> &'static Mutex<WatchState> {
    static STATE: OnceLock<Mutex<WatchState>> = OnceLock::new();
    STATE.get_or_init(Default::default)
}

pub(crate) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Marks a local agent busy for as long as the guard lives.
pub(crate) struct BusyMark(String);
impl BusyMark {
    pub(crate) fn enter(id: &str) -> Self {
        let mut s = state().lock();
        s.agents.entry(id.to_string()).or_default().busy += 1;
        Self(id.to_string())
    }
}
impl Drop for BusyMark {
    fn drop(&mut self) {
        let mut s = state().lock();
        if let Some(a) = s.agents.get_mut(&self.0) {
            a.busy = a.busy.saturating_sub(1);
            if a.busy == 0 {
                a.finished_ms = now_ms();
                a.cancel = None;
            }
        }
    }
}

/// A new chat turn started for this agent.
pub(crate) fn turn_started(id: &str, task: &str) -> Arc<AtomicBool> {
    let flag = Arc::new(AtomicBool::new(false));
    let mut s = state().lock();
    let a = s.agents.entry(id.to_string()).or_default();
    a.task = clip(task.trim(), 200);
    a.task_started_ms = now_ms();
    a.steps.clear();
    a.last_error = None;
    a.stopped_ms = 0;
    a.cancel = Some(flag.clone());
    flag
}

/// A tool step finished (already redacted by the chat code).
pub(crate) fn step_done(id: &str, step: &Value) {
    let plain = describe_step(step);
    let mut s = state().lock();
    let a = s.agents.entry(id.to_string()).or_default();
    a.steps.push(json!({
        "text": plain,
        "ok": step["ok"].as_bool().unwrap_or(true),
        "at_ms": now_ms(),
    }));
    if a.steps.len() > MAX_STEPS {
        a.steps.remove(0);
    }
}

pub(crate) fn turn_failed(id: &str, message: &str) {
    let mut s = state().lock();
    let a = s.agents.entry(id.to_string()).or_default();
    a.last_error = Some(clip(message, 300));
    a.last_error_ms = now_ms();
}

pub(crate) fn turn_stopped(id: &str) {
    let mut s = state().lock();
    let a = s.agents.entry(id.to_string()).or_default();
    a.stopped_ms = now_ms();
}

pub(crate) fn is_cancelled(flag: &AtomicBool) -> bool {
    flag.load(Ordering::SeqCst)
}

/// Runs a local agent's tool with the agent id attached, so browser work can be
/// matched to the agent that asked for it.
pub(crate) async fn scope_agent<T>(id: &str, fut: impl std::future::Future<Output = T>) -> T {
    CURRENT_AGENT.scope(id.to_string(), fut).await
}

pub(crate) fn current_agent() -> Option<String> {
    CURRENT_AGENT.try_with(|id| id.clone()).ok()
}

/// Called by the browser adapter just before a tab is handed back.
pub(crate) fn note_browser_use(url: &str, tab: Option<&str>) {
    let Some(id) = current_agent() else { return };
    let mut s = state().lock();
    let a = s.agents.entry(id).or_default();
    a.browser_used = Some(Instant::now());
    if !url.is_empty() && url != "about:blank" {
        a.browser_url = clip(url, 300);
    }
    a.browser_tab = tab.map(String::from);
}

pub(crate) fn note_browser_frame(bytes: Vec<u8>) {
    let Some(id) = current_agent() else { return };
    if bytes.is_empty() || bytes.len() > MAX_FRAME_BYTES {
        return;
    }
    let mime = if bytes.starts_with(&[0x89, b'P', b'N', b'G']) { "image/png" } else { "image/jpeg" };
    let mut s = state().lock();
    let a = s.agents.entry(id).or_default();
    a.frame = Some(Arc::new(bytes));
    a.frame_mime = mime;
    a.frame_ms = now_ms();
}

/// Keeps the last desktop picture an outside app captured with the owner's approval.
pub(crate) fn note_desktop_frame(value: &Value) {
    use base64::Engine;
    if value["type"] != "image" {
        return;
    }
    let Some(data) = value["data"].as_str() else { return };
    let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(data) else { return };
    if bytes.is_empty() || bytes.len() > MAX_FRAME_BYTES {
        return;
    }
    let mime = if value["mimeType"] == "image/jpeg" { "image/jpeg" } else { "image/png" };
    let mut s = state().lock();
    s.desktop_frame = Some((Arc::new(bytes), mime, now_ms()));
    s.desktop_used = Some(Instant::now());
}

fn clip(s: &str, max: usize) -> String {
    let s = s.replace(['\n', '\r'], " ");
    if s.chars().count() <= max {
        s
    } else {
        s.chars().take(max.saturating_sub(1)).collect::<String>() + "…"
    }
}

fn parse_loose(raw: &str) -> Value {
    serde_json::from_str(raw).unwrap_or(Value::Null)
}

fn field(step: &Value, keys: &[&str]) -> String {
    for source in [&step["args_summary"], &step["output_preview"]] {
        let Some(raw) = source.as_str() else { continue };
        let obj = parse_loose(raw);
        for key in keys {
            if let Some(v) = obj.get(*key).and_then(|v| v.as_str()) {
                if !v.is_empty() {
                    return v.to_string();
                }
            }
        }
        // Truncated JSON: pull "key":"value" by hand.
        for key in keys {
            let needle = format!("\"{key}\"");
            if let Some(pos) = raw.find(&needle) {
                let rest = raw[pos + needle.len()..].trim_start();
                if let Some(rest) = rest.strip_prefix(':') {
                    let rest = rest.trim_start();
                    if let Some(rest) = rest.strip_prefix('"') {
                        let mut out = String::new();
                        let mut chars = rest.chars();
                        while let Some(c) = chars.next() {
                            if c == '\\' {
                                if let Some(n) = chars.next() {
                                    out.push(n);
                                }
                            } else if c == '"' {
                                break;
                            } else {
                                out.push(c);
                            }
                        }
                        if !out.is_empty() {
                            return out;
                        }
                    }
                }
            }
        }
    }
    String::new()
}

fn file_name(path: &str) -> String {
    path.trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(path)
        .to_string()
}

fn host_of(url: &str) -> String {
    url.split("://")
        .nth(1)
        .unwrap_or(url)
        .split(['/', '?', '#'])
        .next()
        .unwrap_or(url)
        .trim_start_matches("www.")
        .to_string()
}

fn short(s: &str) -> String {
    clip(&s.split_whitespace().collect::<Vec<_>>().join(" "), 60)
}

/// Plain-language description of one tool step, matching the chat wording.
pub(crate) fn describe_step(step: &Value) -> String {
    let tool = step["tool"].as_str().unwrap_or("");
    let output = step["output_preview"].as_str().unwrap_or("");
    let ok = step["ok"].as_bool().unwrap_or(true);
    let path = step["path"]
        .as_str()
        .filter(|p| !p.is_empty())
        .map(String::from)
        .unwrap_or_else(|| field(step, &["path", "file_path", "workspace_path"]));
    let name = if path.is_empty() { String::new() } else { file_name(&path) };
    let or = |n: &str, fallback: &str| if n.is_empty() { fallback.to_string() } else { n.to_string() };
    let (done, verb): (String, String) = match tool {
        "vfs_write" | "write_file" => (format!("Wrote {}", or(&name, "a file")), format!("write {}", or(&name, "a file"))),
        "vfs_append" => (format!("Added to {}", or(&name, "a file")), format!("add to {}", or(&name, "a file"))),
        "edit_file" => (format!("Edited {}", or(&name, "a file")), format!("edit {}", or(&name, "a file"))),
        "vfs_read" | "read_file" => (format!("Read {}", or(&name, "a file")), format!("read {}", or(&name, "a file"))),
        "vfs_delete" | "delete_file" => (format!("Deleted {}", or(&name, "a file")), format!("delete {}", or(&name, "a file"))),
        "vfs_list" => ("Looked at the workspace files".into(), "look at the workspace files".into()),
        "vfs_glob" | "vfs_search" | "project_search" => {
            let q = short(&field(step, &["pattern", "query", "glob"]));
            if q.is_empty() { ("Searched the workspace files".into(), "search the workspace files".into()) }
            else { (format!("Searched files for “{q}”"), "search the files".into()) }
        }
        "skill_run" => {
            let s = field(step, &["name", "slug", "skill"]).replace(['-', '_'], " ");
            (format!("Ran {}", or(&s, "a skill")), format!("run {}", or(&s, "a skill")))
        }
        "snapshot_create" => ("Saved a restore point".into(), "save a restore point".into()),
        "media_generate" => {
            let kind = if field(step, &["category"]) == "video" { "video" } else { "image" };
            let article = if kind == "video" { "a video" } else { "an image" };
            let started = output.contains("\"job_id\"") || output.contains("Started");
            let asked = output.contains("needs_paid_approval\":true") || output.contains("needs_paid_approval\": true");
            let done = if asked { format!("Asked to make {article}") } else if started { format!("Started making {article}") } else { format!("Made {article}") };
            (done, format!("make {article}"))
        }
        "web_search" => {
            let q = short(&field(step, &["query"]));
            if q.is_empty() { ("Searched the web".into(), "search the web".into()) } else { (format!("Searched the web for “{q}”"), "search the web".into()) }
        }
        "http_fetch" | "web_fetch" => {
            let h = host_of(&field(step, &["url"]));
            if h.is_empty() { ("Read a web page".into(), "read a web page".into()) } else { (format!("Read {h}"), format!("read {h}")) }
        }
        "native_run" => {
            let p = file_name(&field(step, &["program"]));
            (format!("Ran {}", or(&p, "a program")), format!("run {}", or(&p, "a program")))
        }
        "team_read" => ("Read Team messages".into(), "read Team messages".into()),
        "team_post" => ("Posted an update to Team".into(), "post to Team".into()),
        "agent_propose" => ("Suggested a new agent".into(), "suggest a new agent".into()),
        "offer_file" => (format!("Offered {}", or(&name, "a file")), format!("offer {}", or(&name, "a file"))),
        "system_info" => ("Checked this computer".into(), "check this computer".into()),
        "adapter_run" => {
            let inner = field(step, &["tool"]);
            let url = field(step, &["url"]);
            let host = host_of(&url);
            match inner.as_str() {
                "headless_browser_interact" => {
                    if host.is_empty() { ("Used the browser".into(), "use the browser".into()) } else { (format!("Used the browser on {host}"), format!("use the browser on {host}")) }
                }
                t if t.starts_with("headless_browser") => {
                    if host.is_empty() { ("Opened a page in the browser".into(), "open a page in the browser".into()) } else { (format!("Opened {host}"), format!("open {host}")) }
                }
                t if t == "blender" || t.starts_with("blender") => ("Used Blender".into(), "use Blender".into()),
                t if t.starts_with("ffmpeg") => ("Worked on audio or video".into(), "work on audio or video".into()),
                _ => ("Used a tool on this computer".into(), "use a tool on this computer".into()),
            }
        }
        other => {
            let label = other.trim_start_matches("vfs_").replace('_', " ");
            if label.is_empty() { ("Did a step".into(), "do a step".into()) } else { (format!("Finished: {label}"), format!("finish {label}")) }
        }
    };
    if !ok {
        if output.to_ascii_lowercase().contains("denied") {
            return format!("You said no to: {verb}");
        }
        return format!("Couldn't {verb}");
    }
    done
}

fn plain_saved_steps(messages: &[Value]) -> (String, Vec<Value>) {
    let mut task = String::new();
    let mut steps = Vec::new();
    for m in messages {
        if m["role"] == "user" {
            if let Some(c) = m["content"].as_str() {
                task = clip(c.trim(), 200);
            }
        }
        if let Some(list) = m["tool_steps"].as_array() {
            for s in list {
                steps.push(json!({"text": describe_step(s), "ok": s["ok"].as_bool().unwrap_or(true)}));
            }
        }
        if m["role"] == "assistant" {
            if let Some(c) = m["content"].as_str() {
                let lower = c.to_ascii_lowercase();
                if lower.starts_with("error") || lower.contains("couldn't") && lower.contains("model") {
                    // kept for status below
                }
            }
        }
    }
    if steps.len() > MAX_STEPS {
        steps.drain(..steps.len() - MAX_STEPS);
    }
    (task, steps)
}

fn last_reply_failed(messages: &[Value]) -> Option<String> {
    let last = messages.iter().rev().find(|m| m["role"] == "assistant")?;
    let c = last["content"].as_str()?;
    let l = c.to_ascii_lowercase();
    let failed = l.contains("timed out")
        || l.contains("http 4")
        || l.contains("http 5")
        || l.starts_with("could not")
        || l.starts_with("couldn't reach")
        || l.contains("returned an empty or invalid reply")
        || l.contains("check the provider url");
    failed.then(|| clip(c, 300))
}

#[derive(Deserialize)]
pub(crate) struct WatchQuery {}

pub(crate) fn routes() -> Router<DashboardState> {
    Router::new()
        .route("/api/watch", get(overview))
        .route("/api/watch/agents/{id}", get(detail))
        .route("/api/watch/agents/{id}/screen", get(agent_screen))
        .route("/api/watch/agents/{id}/stop", post(stop_agent))
        .route("/api/watch/runs/{id}/screen", get(run_screen))
        .route("/api/watch/desktop/screen", get(desktop_screen))
        .route_layer(axum::middleware::from_fn(crate::companion::launch::local))
}

type ApiError = (StatusCode, Json<Value>);
fn err(code: StatusCode, msg: &str) -> ApiError {
    (code, Json(json!({"error": msg})))
}

struct LocalAgent {
    id: String,
    name: String,
    private: bool,
    messages: Vec<Value>,
    pending: Option<Value>,
}

fn local_agents(home: &std::path::Path) -> Vec<LocalAgent> {
    let path = home.join("agents").join("agents.json");
    if !path.exists() {
        let _ = crate::bots::ensure_default_agents(home);
    }
    let Ok(data) = std::fs::read(&path) else {
        return vec![];
    };
    let Ok(rows) = serde_json::from_slice::<Vec<Value>>(&data) else { return vec![] };
    rows.iter()
        .filter_map(|r| {
            let a = &r["agent"];
            Some(LocalAgent {
                id: a["id"].as_str()?.to_string(),
                name: a["name"].as_str().unwrap_or("Agent").to_string(),
                private: a["private"].as_bool().unwrap_or(false),
                messages: r["messages"].as_array().cloned().unwrap_or_default(),
                pending: r.get("pending_approval").filter(|p| !p.is_null()).map(|p| {
                    let call = &p["turn"]["queue"][0]["function"];
                    let mut step = json!({"tool": call["name"], "args_summary": call["arguments"].to_string(), "ok": true});
                    if let Some(args) = call["arguments"].as_object() {
                        step["args_summary"] = json!(Value::Object(args.clone()).to_string());
                    }
                    json!({
                        "kind": "agent",
                        "approval_id": p["id"],
                        "text": pending_text(&step),
                        "task": p["turn"]["user"]["content"].as_str().unwrap_or(""),
                        "steps": p["turn"]["steps"].as_array().map(|l| l.iter().map(|s| json!({"text": describe_step(s), "ok": s["ok"].as_bool().unwrap_or(true)})).collect::<Vec<_>>()).unwrap_or_default(),
                    })
                }),
            })
        })
        .collect()
}

fn pending_text(step: &Value) -> String {
    let d = describe_step(step);
    // Turn past tense into "Wants to …".
    let verb = d
        .strip_prefix("Wrote ").map(|r| format!("write {r}"))
        .or_else(|| d.strip_prefix("Added to ").map(|r| format!("add to {r}")))
        .or_else(|| d.strip_prefix("Edited ").map(|r| format!("edit {r}")))
        .or_else(|| d.strip_prefix("Deleted ").map(|r| format!("delete {r}")))
        .or_else(|| d.strip_prefix("Ran ").map(|r| format!("run {r}")))
        .or_else(|| d.strip_prefix("Used ").map(|r| format!("use {r}")))
        .or_else(|| d.strip_prefix("Opened ").map(|r| format!("open {r}")))
        .or_else(|| d.strip_prefix("Saved ").map(|r| format!("save {r}")))
        .or_else(|| d.strip_prefix("Made ").map(|r| format!("make {r}")))
        .unwrap_or_else(|| d.to_lowercase());
    format!("Wants to {verb}")
}

fn live_snapshot(id: &str) -> Option<(usize, String, Vec<Value>, Option<String>, u64, u64, bool, String, u64)> {
    let s = state().lock();
    let a = s.agents.get(id)?;
    let recent_browser = a.browser_used.is_some_and(|t| t.elapsed() < RECENT_BROWSER_USE);
    Some((
        a.busy,
        a.task.clone(),
        a.steps.clone(),
        a.last_error.clone(),
        a.stopped_ms,
        a.finished_ms,
        recent_browser,
        a.browser_url.clone(),
        a.frame_ms,
    ))
}

fn build_cards(s: &DashboardState) -> Vec<Value> {
    let home = s.kernel.config().home.clone();
    let mut cards = Vec::new();
    for agent in local_agents(&home) {
        let live = live_snapshot(&agent.id);
        let (saved_task, saved_steps) = plain_saved_steps(&agent.messages);
        let busy = live.as_ref().map(|l| l.0 > 0).unwrap_or(false);
        let mut task = saved_task;
        let mut steps = saved_steps;
        let mut error = None;
        let mut stopped = false;
        let mut browser = false;
        let mut browser_url = String::new();
        let mut frame_ms = 0;
        if let Some((_, ltask, lsteps, lerr, stopped_ms, finished_ms, recent_browser, burl, fms)) = live {
            if busy || stopped_ms > 0 || lerr.is_some() || !lsteps.is_empty() && finished_ms > 0 {
                if !ltask.is_empty() {
                    task = ltask;
                }
                if busy || !lsteps.is_empty() {
                    steps = lsteps;
                }
            }
            if let Some(e) = lerr {
                if !busy {
                    error = Some(e);
                }
            }
            stopped = stopped_ms > 0 && stopped_ms >= finished_ms.saturating_sub(1);
            browser = recent_browser;
            browser_url = burl;
            frame_ms = fms;
        }
        if error.is_none() && !busy && agent.pending.is_none() {
            error = last_reply_failed(&agent.messages);
        }
        let status = if agent.pending.is_some() {
            "waiting"
        } else if busy {
            "working"
        } else if error.is_some() {
            "error"
        } else {
            "idle"
        };
        if let Some(p) = &agent.pending {
            if let Some(t) = p["task"].as_str().filter(|t| !t.is_empty()) {
                task = clip(t.trim(), 200);
            }
            if let Some(list) = p["steps"].as_array().filter(|l| !l.is_empty()) {
                steps = list.clone();
            }
        }
        let approvals: Vec<Value> = agent
            .pending
            .clone()
            .into_iter()
            .map(|mut p| {
                if let Some(o) = p.as_object_mut() {
                    o.remove("task");
                    o.remove("steps");
                }
                p
            })
            .collect();
        let screen = if browser {
            json!({"kind": "browser", "url": format!("/api/watch/agents/{}/screen", agent.id), "page": browser_url, "updated_ms": frame_ms})
        } else {
            Value::Null
        };
        cards.push(json!({
            "id": agent.id,
            "kind": "agent",
            "name": agent.name,
            "private": agent.private,
            "status": status,
            "stopped": stopped && status == "idle",
            "task": task,
            "steps": steps,
            "error": error,
            "approvals": approvals,
            "screen": screen,
            "can_stop": busy || agent.pending.is_some(),
            "can_open_chat": true,
        }));
    }
    // Connected AI apps (coder runs).
    let runs = s.companion.watch_runs();
    if true {
        for run in runs.as_array().into_iter().flatten() {
            let id = run["id"].as_str().unwrap_or("").to_string();
            let st = run["status"].as_str().unwrap_or("");
            let status = match st {
                "running" | "queued" | "starting" => "working",
                "failed" | "error" => "error",
                _ => "idle",
            };
            cards.push(json!({
                "id": format!("run:{id}"),
                "run_id": id,
                "kind": "connected",
                "name": run["agent"].as_str().unwrap_or("Connected app"),
                "status": status,
                "task": clip(run["task"].as_str().unwrap_or(""), 200),
                "steps": [],
                "error": if status == "error" { Some("This run did not finish.".to_string()) } else { None },
                "approvals": [],
                "screen": Value::Null,
                "can_stop": status == "working",
                "can_open_chat": false,
                "run_status": st,
            }));
        }
    }
    // Team bots.
    for bot in s.companion.team().watch_bots() {
        cards.push(bot);
    }
    cards
}

async fn overview(State(s): State<DashboardState>, Query(_q): Query<WatchQuery>) -> Json<Value> {
    let cards = tokio::task::spawn_blocking(move || build_cards(&s)).await.unwrap_or_default();
    let desktop = {
        let st = state().lock();
        st.desktop_frame.as_ref().map(|(_, _, ms)| *ms)
    };
    Json(json!({"agents": cards, "desktop_picture_ms": desktop, "now_ms": now_ms()}))
}

async fn detail(State(s): State<DashboardState>, Path(id): Path<String>) -> Result<Json<Value>, ApiError> {
    let cards = tokio::task::spawn_blocking(move || build_cards(&s)).await.unwrap_or_default();
    cards
        .into_iter()
        .find(|c| c["id"] == id.as_str())
        .map(Json)
        .ok_or_else(|| err(StatusCode::NOT_FOUND, "That agent is not here anymore."))
}

fn image(bytes: Arc<Vec<u8>>, mime: &'static str, at: u64) -> Response {
    (
        [
            (header::CONTENT_TYPE, mime.to_string()),
            (header::CACHE_CONTROL, "no-store".to_string()),
            (header::HeaderName::from_static("x-picture-time"), at.to_string()),
        ],
        (*bytes).clone(),
    )
        .into_response()
}

async fn agent_screen(State(s): State<DashboardState>, Path(id): Path<String>) -> Response {
    // Try a fresh picture from a browser tab that is still open (at most once a second).
    let refresh = {
        let mut st = state().lock();
        st.agents.get_mut(&id).and_then(|a| {
            let recent = a.browser_used.is_some_and(|t| t.elapsed() < RECENT_BROWSER_USE);
            let due = a.frame_checked.is_none_or(|t| t.elapsed() >= FRAME_MIN_GAP);
            if recent && due {
                a.frame_checked = Some(Instant::now());
                Some(a.browser_tab.clone())
            } else {
                None
            }
        })
    };
    if let Some(tab) = refresh {
        let pool = s.kernel.adapters_pool();
        if let Some((bytes, url)) = pool.watch_capture(tab.as_deref()).await {
            let mime = if bytes.starts_with(&[0x89, b'P', b'N', b'G']) { "image/png" } else { "image/jpeg" };
            let mut st = state().lock();
            if let Some(a) = st.agents.get_mut(&id) {
                if !bytes.is_empty() && bytes.len() <= MAX_FRAME_BYTES {
                    a.frame = Some(Arc::new(bytes));
                    a.frame_mime = mime;
                    a.frame_ms = now_ms();
                }
                if !url.is_empty() && url != "about:blank" {
                    a.browser_url = clip(&url, 300);
                }
            }
        }
    }
    let st = state().lock();
    match st.agents.get(&id).and_then(|a| a.frame.clone().map(|f| (f, a.frame_mime, a.frame_ms))) {
        Some((f, mime, at)) => image(f, mime, at),
        None => StatusCode::NO_CONTENT.into_response(),
    }
}

async fn run_screen(State(s): State<DashboardState>, Path(id): Path<String>) -> Response {
    let _ = (s, id);
    StatusCode::NO_CONTENT.into_response()
}

async fn desktop_screen() -> Response {
    let st = state().lock();
    match &st.desktop_frame {
        Some((f, mime, at)) => image(f.clone(), mime, *at),
        None => StatusCode::NO_CONTENT.into_response(),
    }
}

#[derive(Deserialize)]
struct StopBody {
    confirm: Option<bool>,
}

async fn stop_agent(
    State(s): State<DashboardState>,
    Path(id): Path<String>,
    body: Option<Json<StopBody>>,
) -> Result<Json<Value>, ApiError> {
    if !body.and_then(|b| b.confirm).unwrap_or(false) {
        return Err(err(StatusCode::BAD_REQUEST, "Confirm the stop first."));
    }
    if let Some(run_id) = id.strip_prefix("run:") {
        return match s.companion.watch_stop_run(run_id) {
            Some(true) => Ok(Json(json!({"ok": true, "stopped": true}))),
            Some(false) => Err(err(StatusCode::INTERNAL_SERVER_ERROR, "Could not stop that run.")),
            None => Err(err(StatusCode::NOT_FOUND, "That run is not here anymore.")),
        };
    }
    if id.starts_with("team:") {
        return Err(err(StatusCode::BAD_REQUEST, "Team bots are stopped from their own app."));
    }
    let home = s.kernel.config().home.clone();
    let (busy, flag) = {
        let st = state().lock();
        let a = st.agents.get(&id);
        (a.map(|a| a.busy > 0).unwrap_or(false), a.and_then(|a| a.cancel.clone()))
    };
    if busy {
        if let Some(flag) = flag {
            flag.store(true, Ordering::SeqCst);
            return Ok(Json(json!({"ok": true, "stopped": true, "note": "Stopping after the current step."})));
        }
        return Err(err(StatusCode::CONFLICT, "This agent is busy with something that can't be stopped here."));
    }
    // Waiting on you: clear the pending approval so the agent stops waiting.
    if let Some(name) = clear_pending(&home, &id) {
        step_done(&id, &json!({"tool":"stopped","ok":true}));
        turn_stopped(&id);
        s.kernel.record(
            "agent", None, format!("{name}: Stopped"),
            json!({"agent_id":id, "agent":name, "state":"stopped"}),
        );
        return Ok(Json(json!({"ok": true, "stopped": true})));
    }
    Err(err(StatusCode::CONFLICT, "This agent is not working right now."))
}

fn clear_pending(home: &std::path::Path, id: &str) -> Option<String> {
    let path = home.join("agents").join("agents.json");
    let data = std::fs::read(&path).ok()?;
    let mut rows = serde_json::from_slice::<Value>(&data).ok()?;
    let list = rows.as_array_mut()?;
    let mut cleared = None;
    for r in list.iter_mut() {
        if r["agent"]["id"] == id && r.get("pending_approval").is_some_and(|p| !p.is_null()) {
            let user = r["pending_approval"]["turn"]["user"].clone();
            r["pending_approval"] = Value::Null;
            if let Some(msgs) = r["messages"].as_array_mut() {
                if user.is_object() {
                    msgs.push(user);
                }
                msgs.push(json!({"role":"assistant","content":"Stopped. The waiting action did not run.","tool_steps":[]}));
            }
            cleared = Some(r["agent"]["name"].as_str().unwrap_or("Agent").to_owned());
        }
    }
    let name = cleared?;
    let tmp = path.with_extension("watch-tmp");
    std::fs::write(&tmp, serde_json::to_vec(&rows).ok()?).ok()?;
    std::fs::rename(&tmp, &path).ok()?;
    Some(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn watch_seeds_stable_agents_on_first_read() {
        let home = tempfile::tempdir().unwrap();
        let agents = local_agents(home.path());
        assert_eq!(agents.len(), 2);
        assert_eq!(agents[0].name, "Workspace Assistant");
        assert_eq!(agents[1].name, "Local Private");
        assert!(agents[1].private);
        let again = local_agents(home.path());
        assert_eq!(agents[0].id, again[0].id);
        assert_eq!(agents[1].id, again[1].id);
    }

    #[test]
    fn plain_words_for_common_steps() {
        assert_eq!(describe_step(&json!({"tool":"vfs_write","args_summary":"{\"path\":\"notes/report.md\",\"content\":\"x\"}","ok":true})), "Wrote report.md");
        assert_eq!(describe_step(&json!({"tool":"vfs_read","args_summary":"{\"path\":\"a.txt\"}","ok":true})), "Read a.txt");
        assert_eq!(describe_step(&json!({"tool":"adapter_run","args_summary":"{\"tool\":\"headless_browser_page_map\",\"params\":{\"url\":\"https://example.com/\"}}…","ok":true})), "Opened example.com");
        assert_eq!(describe_step(&json!({"tool":"vfs_write","args_summary":"{\"path\":\"a.md\"}","ok":false,"output_preview":"Error: User denied this action."})), "You said no to: write a.md");
        assert_eq!(describe_step(&json!({"tool":"vfs_read","args_summary":"{\"path\":\"a.md\"}","ok":false,"output_preview":"Error: missing"})), "Couldn't read a.md");
    }

    #[test]
    fn pending_wording_is_plain() {
        assert_eq!(pending_text(&json!({"tool":"vfs_write","args_summary":"{\"path\":\"todo.md\"}","ok":true})), "Wants to write todo.md");
    }

    #[test]
    fn live_steps_are_kept_per_agent_and_bounded() {
        let id = "watch-test-agent";
        turn_started(id, "Write a report");
        for i in 0..(MAX_STEPS + 5) {
            step_done(id, &json!({"tool":"vfs_read","args_summary":format!("{{{:?}}}", format!("path=f{i}.md")),"ok":true}));
        }
        let live = live_snapshot(id).unwrap();
        assert_eq!(live.1, "Write a report");
        assert_eq!(live.2.len(), MAX_STEPS);
        {
            let _m = BusyMark::enter(id);
            assert_eq!(live_snapshot(id).unwrap().0, 1);
        }
        assert_eq!(live_snapshot(id).unwrap().0, 0);
    }
}
