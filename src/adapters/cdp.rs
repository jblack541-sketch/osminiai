mod capture;
mod input;
pub mod route;
pub use route::{
    content_type_for, parse_override_spec, parse_overrides, url_pattern_matches, LoadedOverride,
    UrlOverride,
};
use crate::adapters::browser::{
    file_url, init_scripts_from_args, wait_until_from_args, BrowserLaunchOpts, Viewport, WaitUntil,
    DEFAULT_NAV_TIMEOUT_MS, REDUCED_MOTION_SCRIPT, WAIT_STABLE_INTERVAL_MS,
    WAIT_STABLE_MATCH_PERCENT, WAIT_STABLE_MEAN_DELTA,
};
use crate::adapters::live_tabs::should_skip_navigate;
use crate::error::{OsMiniError, Result};
use crate::vfs::Vfs;
use base64::Engine;
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;
use tokio::time::{sleep, Instant};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{connect_async_with_config, MaybeTlsStream, WebSocketStream};

type WsStream = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;

const NETWORK_IDLE_MS: u64 = 500;
pub const DEBUG_PORT_POLL_MS: u64 = 4;
pub const BLANK_RESET_URL: &str = "data:text/html,";

pub fn is_blank_url(url: &str) -> bool {
    let trimmed = url.trim();
    trimmed.is_empty() || trimmed == "about:blank" || trimmed == BLANK_RESET_URL
}

#[derive(Debug, Clone)]
pub struct BrowserReady {
    pub port: u16,
    pub browser_ws: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BrowserStep {
    pub action: String,
    #[serde(default)]
    pub wait_enabled: bool,
    pub key: Option<String>,
    #[serde(default)]
    pub modifiers: Vec<String>,
    pub delta_x: Option<f64>,
    pub delta_y: Option<f64>,
    pub path: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub html_path: Option<String>,
    #[serde(default)]
    pub ms: Option<u64>,
    #[serde(default)]
    pub selector: Option<String>,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub expression: Option<String>,
    #[serde(default)]
    pub script: Option<String>,
    #[serde(default)]
    pub output: Option<String>,
    /// Host filesystem path for screenshot, dump_dom and save_storage output,
    /// sandboxed to the session workspace, the current directory and mounts.
    #[serde(default)]
    pub output_host: Option<String>,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
    #[serde(default)]
    pub wait_until: Option<String>,
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub height: Option<u32>,
    #[serde(default)]
    pub device_scale_factor: Option<f64>,
    #[serde(default)]
    pub r#ref: Option<u32>,
    #[serde(default)]
    pub click_ref: Option<u32>,
    #[serde(default)]
    pub type_ref: Option<Value>,
    #[serde(default)]
    pub check_blank: Option<bool>,
    #[serde(default)]
    pub diff_against: Option<String>,
    #[serde(default)]
    pub return_map: Option<bool>,
    #[serde(default)]
    pub wait_stable: Option<bool>,
    #[serde(default)]
    pub force_reload: Option<bool>,
    #[serde(default)]
    pub interval_ms: Option<u64>,
    pub count: Option<u64>,
    pub duration_ms: Option<u64>,
    pub origin: Option<String>,
    #[serde(default)]
    pub polling: Option<Value>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitPolling {
    Raf,
    Mutation,
    Interval(Option<u64>),
}

impl WaitPolling {
    pub fn parse(raw: Option<&Value>, interval_ms: Option<u64>) -> Result<Self> {
        let fixed_interval = interval_ms.map(|ms| ms.max(1));
        match raw {
            None => {
                if let Some(ms) = fixed_interval {
                    Ok(Self::Interval(Some(ms)))
                } else {
                    Ok(Self::Raf)
                }
            }
            Some(Value::Null) => Ok(Self::Raf),
            Some(Value::String(text)) => match text.trim().to_ascii_lowercase().as_str() {
                "" | "raf" | "animationframe" | "requestanimationframe" => Ok(Self::Raf),
                "mutation" | "mutationobserver" | "dom" => Ok(Self::Mutation),
                "interval" | "host" | "poll" => Ok(Self::Interval(fixed_interval)),
                other => Err(OsMiniError::Invalid(format!(
                    "polling must be 'raf', 'mutation', 'interval', or a positive millisecond number (got '{other}')"
                ))),
            },
            Some(Value::Number(num)) => match num.as_u64() {
                Some(ms) if ms > 0 => Ok(Self::Interval(Some(ms))),
                _ => Err(OsMiniError::Invalid(
                    "polling interval must be a positive integer in milliseconds".into(),
                )),
            },
            Some(_) => Err(OsMiniError::Invalid(
                "polling must be 'raf', 'mutation', 'interval', or a positive millisecond number"
                    .into(),
            )),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Raf => "raf",
            Self::Mutation => "mutation",
            Self::Interval(_) => "interval",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StepResult {
    pub action: String,
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    /// Host filesystem path written for `output_host`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_host: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
}

#[derive(Debug, Clone)]
pub struct InteractOptions {
    pub console_log: bool,
    pub network_log: bool,
    pub network_all: bool,
    pub max_ms: Option<u64>,
    pub wait_ms: u64,
    pub wait_until: WaitUntil,
    pub viewport: Viewport,
    pub init_scripts: Vec<String>,
    /// Whole-call budget. Raised to cover `max_ms` when the caller did not pass `timeout_ms`.
    pub timeout_ms: u64,
    /// True when the caller passed `timeout_ms` explicitly.
    pub explicit_timeout: bool,
    pub launch: BrowserLaunchOpts,
    pub live_tab: bool,
    pub force_reload: bool,
    pub url_overrides: Vec<UrlOverride>,
}

/// Slack past `max_ms` so the clean partial-result cap fires before the hard timeout.
pub const MAX_MS_TIMEOUT_GRACE_MS: u64 = 5_000;

/// Effective whole-call timeout: the caller's `timeout_ms` is honored as given;
/// without one, the default is raised so it never fires before `max_ms`.
pub fn effective_timeout_ms(default_ms: u64, explicit: bool, max_ms: Option<u64>) -> u64 {
    match max_ms {
        Some(cap) if !explicit => default_ms.max(cap.saturating_add(MAX_MS_TIMEOUT_GRACE_MS)),
        _ => default_ms,
    }
    .max(1)
}

impl InteractOptions {
    /// Per-navigation timeout. Uses the full call budget when the caller passed
    /// `timeout_ms` or `max_ms`; otherwise keeps the 30 s navigation default.
    pub fn nav_timeout_ms(&self) -> u64 {
        if self.explicit_timeout || self.max_ms.is_some() {
            self.timeout_ms.max(1)
        } else {
            self.timeout_ms.min(DEFAULT_NAV_TIMEOUT_MS).max(1)
        }
    }

    pub fn from_args(args: &Value, timeout_ms: u64) -> Result<Self> {
        let launch = launch_opts_from_args(args)?;
        let mut init_scripts = init_scripts_from_args(args)?;
        if launch.reduced_motion() {
            init_scripts.insert(0, REDUCED_MOTION_SCRIPT.to_string());
        }
        let timeout_ms = args["timeout_ms"].as_u64().unwrap_or(timeout_ms);
        let explicit_timeout = args.get("timeout_ms").and_then(Value::as_u64).is_some();
        let max_ms = args
            .get("max_ms")
            .map(|v| {
                v.as_u64().ok_or_else(|| {
                    OsMiniError::Invalid("max_ms requires unsigned milliseconds".into())
                })
            })
            .transpose()?;
        Ok(Self {
            console_log: args["console_log"].as_bool().unwrap_or(false),
            network_all: args["network_log"] == "all",
            network_log: match args.get("network_log") {
                None => false,
                Some(Value::Bool(v)) => *v,
                Some(v) if v == "all" => true,
                _ => {
                    return Err(OsMiniError::Invalid(
                        "network_log expects true, false or all".into(),
                    ))
                }
            },
            max_ms,
            wait_ms: launch.wait_ms,
            wait_until: wait_until_from_args(args)?,
            viewport: Viewport::from_args(args)?,
            init_scripts,
            timeout_ms: effective_timeout_ms(timeout_ms, explicit_timeout, max_ms),
            explicit_timeout,
            launch,
            live_tab: crate::adapters::live_tabs::keep_live_tab(args),
            force_reload: crate::adapters::live_tabs::force_reload(args),
            url_overrides: parse_overrides(args)?,
        })
    }
}

pub fn parse_steps(args: &Value) -> Result<Vec<BrowserStep>> {
    let steps = super::qa::steps(args)?;
    if steps.is_empty() {
        return Err(OsMiniError::Invalid(
            "interactive browser steps cannot be empty".into(),
        ));
    }
    for step in &steps {
        validate_step(step)?;
    }
    Ok(steps)
}

fn validate_step(step: &BrowserStep) -> Result<()> {
    match step.action.as_str() {
        "navigate" => {
            if step.url.is_none() && step.html_path.is_none() {
                return Err(OsMiniError::Invalid(
                    "navigate requires url or html_path".into(),
                ));
            }
            if let Some(wait_until) = &step.wait_until {
                WaitUntil::parse(Some(wait_until))?;
            }
        }
        "sample" => {
            let interval = step.interval_ms.unwrap_or(250);
            if step.expression.as_deref().unwrap_or("").trim().is_empty()
                || interval < 10
                || (step.count.is_none() && step.duration_ms.is_none())
                || step.count == Some(0)
                || step.duration_ms == Some(0)
            {
                return Err(OsMiniError::Invalid("sample requires expression, interval_ms >= 10 and positive count or duration_ms".into()));
            }
            if step.count.unwrap_or(0) > 500
                || step.duration_ms.unwrap_or(0).div_ceil(interval) > 500
            {
                return Err(OsMiniError::Invalid("sample limit is 500 samples".into()));
            }
        }
        "save_storage" | "restore_storage" => {
            storage_path(step)?;
        }
        "close_tab" | "list_tabs" => {}
        "wait_ms" | "wait" => {
            if step.ms.is_none() {
                return Err(OsMiniError::Invalid("wait_ms requires ms".into()));
            }
        }
        "press" | "key_press" | "key" | "hover" | "scroll" | "upload" | "download" => input::validate(step)?,
        "wait_stable" => {}
        "wait_for_selector" => {
            if step.selector.as_deref().unwrap_or("").is_empty() {
                return Err(OsMiniError::Invalid(
                    "wait_for_selector requires selector".into(),
                ));
            }
            WaitPolling::parse(step.polling.as_ref(), step.interval_ms)?;
        }
        "click" | "wait_enabled" => {
            WaitPolling::parse(step.polling.as_ref(), step.interval_ms)?;
            if step.text.as_deref().unwrap_or("").trim().is_empty()
                && step.selector.as_deref().unwrap_or("").is_empty()
                && step_ref(step).is_none()
            {
                return Err(OsMiniError::Invalid(format!(
                    "{} requires selector, text or ref",
                    step.action
                )));
            }
        }
        "click_ref" => {
            if step_ref(step).is_none() {
                return Err(OsMiniError::Invalid(
                    "click_ref requires a ref number".into(),
                ));
            }
        }
        "page_map" | "observe" => {}
        "type_ref" => {
            if step_ref(step).is_none()
                || crate::adapters::page_map::text_from_type_ref(
                    step.type_ref.as_ref(),
                    step.text.as_deref(),
                )
                .is_none()
            {
                return Err(OsMiniError::Invalid(
                    "type_ref requires ref and text".into(),
                ));
            }
        }
        "wait_for" => {
            if step_expression(step).is_empty() {
                return Err(OsMiniError::Invalid("wait_for requires expression".into()));
            }
            WaitPolling::parse(step.polling.as_ref(), step.interval_ms)?;
        }
        "type" => {
            let has_target =
                !step.selector.as_deref().unwrap_or("").is_empty() || step_ref(step).is_some();
            let has_text = step.text.is_some()
                || crate::adapters::page_map::text_from_type_ref(step.type_ref.as_ref(), None)
                    .is_some();
            if !has_target || !has_text {
                return Err(OsMiniError::Invalid(
                    "type requires selector or type_ref, plus text".into(),
                ));
            }
        }
        "eval_js" => {
            if step.expression.as_deref().unwrap_or("").is_empty() {
                return Err(OsMiniError::Invalid("eval_js requires expression".into()));
            }
        }
        "init_script" | "evaluate_on_new_document" => {
            if step_expression(step).is_empty() {
                return Err(OsMiniError::Invalid(format!(
                    "{} requires expression or script",
                    step.action
                )));
            }
        }
        "set_viewport" => {
            if step.width.is_none() || step.height.is_none() {
                return Err(OsMiniError::Invalid(
                    "set_viewport requires width and height".into(),
                ));
            }
            Viewport::new(
                step.width.unwrap_or(0),
                step.height.unwrap_or(0),
                step.device_scale_factor.unwrap_or(1.0),
            )?;
        }
        "screenshot" | "dump_dom" => {}
        other => {
            return Err(OsMiniError::Invalid(format!(
                "unsupported browser step '{other}'"
            )));
        }
    }
    Ok(())
}

fn step_ref(step: &BrowserStep) -> Option<u32> {
    crate::adapters::page_map::ref_from_step_fields(
        &step.action,
        step.r#ref,
        step.click_ref,
        step.type_ref.as_ref(),
    )
}

fn step_expression(step: &BrowserStep) -> String {
    step.expression
        .clone()
        .or_else(|| step.script.clone())
        .unwrap_or_default()
}

pub fn parse_devtools_listening(text: &str) -> Option<BrowserReady> {
    for line in text.lines() {
        let Some(idx) = line.find("DevTools listening on ") else {
            continue;
        };
        let url = line[idx + "DevTools listening on ".len()..].trim();
        if !is_local_ws(url) {
            continue;
        }
        if let Some(port) = port_from_ws_url(url) {
            return Some(BrowserReady {
                port,
                browser_ws: Some(url.to_string()),
            });
        }
    }
    None
}

pub fn parse_devtools_active_port(text: &str) -> Option<BrowserReady> {
    let mut lines = text.lines();
    let port = lines.next()?.trim().parse::<u16>().ok()?;
    if port == 0 {
        return None;
    }
    let browser_ws = lines.next().and_then(|line| {
        let path = line.trim();
        if path.is_empty() {
            None
        } else if is_local_ws(path) {
            Some(path.to_string())
        } else if path.starts_with('/') {
            Some(format!("ws://127.0.0.1:{port}{path}"))
        } else {
            Some(format!("ws://127.0.0.1:{port}/{path}"))
        }
    });
    Some(BrowserReady { port, browser_ws })
}

fn port_from_ws_url(url: &str) -> Option<u16> {
    let rest = url
        .strip_prefix("ws://127.0.0.1:")
        .or_else(|| url.strip_prefix("ws://localhost:"))?;
    let port = rest.split('/').next()?.parse::<u16>().ok()?;
    (port > 0).then_some(port)
}

pub fn page_websocket_url(port: u16, target_id: &str) -> String {
    format!("ws://127.0.0.1:{port}/devtools/page/{target_id}")
}

pub fn target_id_from_page_ws(ws: &str) -> Option<String> {
    let id = ws.rsplit('/').next()?.trim();
    if id.is_empty() {
        None
    } else {
        Some(id.to_string())
    }
}

pub async fn wait_for_debug_port(user_data_dir: &Path, timeout_ms: u64) -> Result<u16> {
    Ok(wait_for_debug_endpoint(user_data_dir, timeout_ms)
        .await?
        .port)
}

pub async fn wait_for_debug_endpoint(
    user_data_dir: &Path,
    timeout_ms: u64,
) -> Result<BrowserReady> {
    let path = user_data_dir.join("DevToolsActivePort");
    let deadline = Instant::now() + Duration::from_millis(timeout_ms.max(1));
    loop {
        if path.exists() {
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            if let Some(ready) = parse_devtools_active_port(&text) {
                return Ok(ready);
            }
        }
        if Instant::now() >= deadline {
            return Err(OsMiniError::Timeout(timeout_ms));
        }
        sleep(Duration::from_millis(DEBUG_PORT_POLL_MS)).await;
    }
}

pub async fn discover_page_ws(port: u16) -> Result<String> {
    discover_ws(port, None).await
}

pub async fn discover_browser_ws(port: u16) -> Result<String> {
    let version = fetch_json(&format!("http://127.0.0.1:{port}/json/version")).await?;
    if let Some(url) = version.get("webSocketDebuggerUrl").and_then(|v| v.as_str()) {
        if is_local_ws(url) {
            return Ok(url.to_string());
        }
    }
    Err(OsMiniError::Other(
        "Chrome DevTools did not advertise a local browser websocket".into(),
    ))
}

pub async fn discover_target_ws(port: u16, target_id: &str) -> Result<String> {
    discover_ws(port, Some(target_id)).await
}

fn local_http_client() -> Result<&'static reqwest::Client> {
    static CLIENT: OnceLock<std::result::Result<reqwest::Client, String>> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            reqwest::Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(5))
                .build()
                .map_err(|e| e.to_string())
        })
        .as_ref()
        .map_err(|e| OsMiniError::Other(e.clone()))
}

async fn discover_ws(port: u16, target_id: Option<&str>) -> Result<String> {
    let client = local_http_client()?;
    let version_url = format!("http://127.0.0.1:{port}/json/version");
    let version: Value = client
        .get(&version_url)
        .send()
        .await
        .map_err(|e| OsMiniError::Other(format!("CDP version probe failed: {e}")))?
        .json()
        .await
        .map_err(|e| OsMiniError::Other(format!("CDP version JSON failed: {e}")))?;
    if let Ok(list) = client
        .get(format!("http://127.0.0.1:{port}/json/list"))
        .send()
        .await
    {
        if let Ok(targets) = list.json::<Vec<Value>>().await {
            for target in targets {
                let kind = target.get("type").and_then(|v| v.as_str()).unwrap_or("");
                if kind != "page" {
                    continue;
                }
                if let Some(wanted) = target_id {
                    let id = target.get("id").and_then(|v| v.as_str()).unwrap_or("");
                    if id != wanted {
                        continue;
                    }
                }
                if let Some(ws) = target.get("webSocketDebuggerUrl").and_then(|v| v.as_str()) {
                    if is_local_ws(ws) {
                        return Ok(ws.to_string());
                    }
                }
            }
        }
    }
    if target_id.is_none() {
        if let Some(url) = version.get("webSocketDebuggerUrl").and_then(|v| v.as_str()) {
            if is_local_ws(url) {
                return Ok(url.to_string());
            }
        }
    }
    Err(OsMiniError::Other(
        "Chrome DevTools did not advertise a local websocket".into(),
    ))
}

fn is_local_ws(url: &str) -> bool {
    url.starts_with("ws://127.0.0.1") || url.starts_with("ws://localhost")
}

async fn fetch_json(url: &str) -> Result<Value> {
    let client = local_http_client()?;
    client
        .get(url)
        .send()
        .await
        .map_err(|e| OsMiniError::Other(format!("CDP probe failed: {e}")))?
        .json()
        .await
        .map_err(|e| OsMiniError::Other(format!("CDP JSON failed: {e}")))
}

pub struct CdpClient {
    ws: WsStream,
    next_id: u64,
    session_id: Option<String>,
    capture: capture::Capture,
    events: VecDeque<Value>,
    saw_dom_content: bool,
    saw_load: bool,
    inflight: HashSet<String>,
    last_network_activity: Instant,
    init_script_ids: Vec<String>,
    page_enabled: bool,
    runtime_enabled: bool,
    network_enabled: bool,
    lifecycle_enabled: bool,
    current_viewport: Option<Viewport>,
    applied_init_scripts: Vec<String>,
    init_scripts_dirty: bool,
    applied_blocked_urls: Vec<String>,
    reduced_motion_enabled: bool,
    last_known_url: String,
    visited_origins: HashSet<String>,
    url_overrides: Vec<LoadedOverride>,
    applied_override_patterns: Vec<String>,
    fetch_enabled: bool,
    fetch_pending: VecDeque<Value>,
    override_hits: u64,
}

impl CdpClient {
    pub async fn connect(ws_url: &str) -> Result<Self> {
        let (ws, _) = connect_async_with_config(ws_url, None, true)
            .await
            .map_err(|e| OsMiniError::Other(format!("CDP websocket connect failed: {e}")))?;
        Ok(Self {
            ws,
            next_id: 1,
            session_id: None,
            capture: Default::default(),
            events: VecDeque::new(),
            saw_dom_content: false,
            saw_load: false,
            inflight: HashSet::new(),
            last_network_activity: Instant::now(),
            init_script_ids: Vec::new(),
            page_enabled: false,
            runtime_enabled: false,
            network_enabled: false,
            lifecycle_enabled: false,
            current_viewport: None,
            applied_init_scripts: Vec::new(),
            init_scripts_dirty: false,
            applied_blocked_urls: Vec::new(),
            reduced_motion_enabled: false,
            last_known_url: String::new(),
            visited_origins: HashSet::new(),
            url_overrides: Vec::new(),
            applied_override_patterns: Vec::new(),
            fetch_enabled: false,
            fetch_pending: VecDeque::new(),
            override_hits: 0,
        })
    }

    pub async fn attach_page_target(&mut self, target_id: &str) -> Result<bool> {
        let result = self
            .call(
                "Target.attachToTarget",
                json!({"targetId": target_id, "flatten": true}),
            )
            .await?;
        if let Some(sid) = result
            .get("sessionId")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        {
            self.session_id = Some(sid.to_string());
            Ok(true)
        } else {
            Ok(false)
        }
    }

    pub fn last_known_url(&self) -> &str {
        &self.last_known_url
    }

    pub fn set_last_known_url(&mut self, url: String) {
        if let Some(origin) = crate::adapters::site_profiles::origin_from_url(&url) {
            self.visited_origins.insert(origin);
        }
        self.last_known_url = url;
    }

    pub async fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        let id = self.next_id;
        self.next_id += 1;
        let payload = if let Some(sid) = self.session_id.as_deref() {
            json!({"id": id, "method": method, "params": params, "sessionId": sid})
        } else {
            json!({"id": id, "method": method, "params": params})
        };
        self.ws
            .send(Message::Text(payload.to_string().into()))
            .await
            .map_err(|e| OsMiniError::Other(format!("CDP send failed: {e}")))?;
        loop {
            let value = self.recv_value().await?;
            if value.get("id").and_then(|v| v.as_u64()) == Some(id) {
                if let Some(err) = value.get("error") {
                    return Err(OsMiniError::Other(format!("CDP {method} failed: {err}")));
                }
                return Ok(value.get("result").cloned().unwrap_or(Value::Null));
            }
            self.note_event(&value);
        }
    }

    /// Send a batch of independent CDP commands in a single pipelined flush and
    /// collect all responses in order.
    pub async fn call_batch(
        &mut self,
        requests: Vec<(&str, Value, bool)>,
    ) -> Result<Vec<Option<Value>>> {
        if requests.is_empty() {
            return Ok(Vec::new());
        }
        let count = requests.len();
        let start_id = self.next_id;
        let mut meta: Vec<(u64, String, bool)> = Vec::with_capacity(count);
        for (method, params, required) in requests {
            let id = self.next_id;
            self.next_id += 1;
            let payload = if let Some(sid) = self.session_id.as_deref() {
                json!({"id": id, "method": method, "params": params, "sessionId": sid})
            } else {
                json!({"id": id, "method": method, "params": params})
            };
            self.ws
                .feed(Message::Text(payload.to_string().into()))
                .await
                .map_err(|e| OsMiniError::Other(format!("CDP send failed: {e}")))?;
            meta.push((id, method.to_string(), required));
        }
        self.ws
            .flush()
            .await
            .map_err(|e| OsMiniError::Other(format!("CDP flush failed: {e}")))?;

        let mut results: Vec<Option<Value>> = vec![None; count];
        let mut completed = vec![false; count];
        let mut remaining = count;
        let mut first_err: Option<OsMiniError> = None;

        while remaining > 0 {
            let value = self.recv_value().await?;
            if let Some(id) = value.get("id").and_then(|v| v.as_u64()) {
                if id >= start_id && (id - start_id) < count as u64 {
                    let idx = (id - start_id) as usize;
                    if !completed[idx] {
                        completed[idx] = true;
                        remaining -= 1;
                        if let Some(err) = value.get("error") {
                            if meta[idx].2 && first_err.is_none() {
                                first_err = Some(OsMiniError::Other(format!(
                                    "CDP {} failed: {err}",
                                    meta[idx].1
                                )));
                            }
                        } else {
                            results[idx] =
                                Some(value.get("result").cloned().unwrap_or(Value::Null));
                        }
                    }
                }
                continue;
            }
            self.note_event(&value);
        }

        if let Some(err) = first_err {
            return Err(err);
        }
        Ok(results)
    }

    async fn recv_value(&mut self) -> Result<Value> {
        // Paused requests block the page until answered, so answer them while
        // any caller is reading, including ones left over from a cancelled read.
        self.flush_fetch_pending().await?;
        loop {
            let value = self.recv_raw().await?;
            if value.get("method").and_then(Value::as_str) == Some("Fetch.requestPaused") {
                self.fetch_pending.push_back(value);
                self.flush_fetch_pending().await?;
                continue;
            }
            return Ok(value);
        }
    }

    async fn recv_raw(&mut self) -> Result<Value> {
        loop {
            let msg = self
                .ws
                .next()
                .await
                .ok_or_else(|| OsMiniError::Other("CDP websocket closed".into()))?
                .map_err(|e| OsMiniError::Other(format!("CDP websocket error: {e}")))?;
            let text = match msg {
                Message::Text(text) => text.to_string(),
                Message::Binary(bin) => String::from_utf8_lossy(&bin).into_owned(),
                Message::Ping(_) | Message::Pong(_) | Message::Frame(_) => continue,
                Message::Close(_) => {
                    return Err(OsMiniError::Other("CDP websocket closed".into()));
                }
            };
            return Ok(serde_json::from_str(&text)?);
        }
    }

    fn note_event(&mut self, value: &Value) {
        if let Some(expected_sid) = self.session_id.as_deref() {
            if let Some(event_sid) = value.get("sessionId").and_then(|v| v.as_str()) {
                if event_sid != expected_sid {
                    return;
                }
            }
        }
        let method = value.get("method").and_then(|v| v.as_str()).unwrap_or("");
        self.capture.event(method, &value["params"]);
        match method {
            "Page.domContentEventFired" => self.saw_dom_content = true,
            "Page.loadEventFired" => {
                self.saw_dom_content = true;
                self.saw_load = true;
            }
            "Page.lifecycleEvent" => {
                let name = value
                    .get("params")
                    .and_then(|p| p.get("name"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                if name.eq_ignore_ascii_case("DOMContentLoaded") {
                    self.saw_dom_content = true;
                }
                if name.eq_ignore_ascii_case("load") {
                    self.saw_dom_content = true;
                    self.saw_load = true;
                }
            }
            "Page.frameNavigated" => {
                if let Some(frame) = value.get("params").and_then(|p| p.get("frame")) {
                    if frame.get("parentId").is_none() {
                        if let Some(url) = frame.get("url").and_then(|v| v.as_str()) {
                            if !url.is_empty() {
                                if let Some(origin) =
                                    crate::adapters::site_profiles::origin_from_url(url)
                                {
                                    self.visited_origins.insert(origin);
                                }
                                self.last_known_url = url.to_string();
                            }
                        }
                    }
                }
            }
            "Page.navigatedWithinDocument" => {
                if let Some(url) = value
                    .get("params")
                    .and_then(|p| p.get("url"))
                    .and_then(|v| v.as_str())
                {
                    if !url.is_empty() {
                        if let Some(origin) = crate::adapters::site_profiles::origin_from_url(url) {
                            self.visited_origins.insert(origin);
                        }
                        self.last_known_url = url.to_string();
                    }
                }
            }
            "Network.requestWillBeSent" => {
                if let Some(id) = value
                    .get("params")
                    .and_then(|p| p.get("requestId"))
                    .and_then(|v| v.as_str())
                {
                    self.inflight.insert(id.to_string());
                    self.last_network_activity = Instant::now();
                }
            }
            "Network.loadingFinished" | "Network.loadingFailed" => {
                if let Some(id) = value
                    .get("params")
                    .and_then(|p| p.get("requestId"))
                    .and_then(|v| v.as_str())
                {
                    self.inflight.remove(id);
                    self.last_network_activity = Instant::now();
                }
            }
            _ => {}
        }
        if !method.is_empty() {
            self.events.push_back(value.clone());
            if self.events.len() > 256 {
                self.events.pop_front();
            }
        }
    }

    fn reset_lifecycle(&mut self) {
        self.saw_dom_content = false;
        self.saw_load = false;
        self.inflight.clear();
        self.last_network_activity = Instant::now();
        self.events.clear();
    }

    pub async fn prepare_page(
        &mut self,
        viewport: Viewport,
        init_scripts: &[String],
    ) -> Result<()> {
        self.prepare_page_for(viewport, init_scripts, &BrowserLaunchOpts::default(), false)
            .await
    }

    pub async fn prepare_page_with(
        &mut self,
        viewport: Viewport,
        init_scripts: &[String],
        launch: &BrowserLaunchOpts,
    ) -> Result<()> {
        self.prepare_page_for(
            viewport,
            init_scripts,
            launch,
            !launch.block_urls.is_empty(),
        )
        .await
    }

    pub async fn prepare_page_for(
        &mut self,
        viewport: Viewport,
        init_scripts: &[String],
        launch: &BrowserLaunchOpts,
        need_network: bool,
    ) -> Result<()> {
        let want_network = need_network || !launch.block_urls.is_empty();
        let mut batch: Vec<(&str, Value, bool)> = Vec::new();
        let mut enable_page = false;
        let mut enable_runtime = false;
        let mut enable_lifecycle = false;
        let mut enable_network = false;
        let mut update_blocks = false;
        let mut update_reduced_motion = false;
        let mut update_viewport = false;
        let mut init_indices: Vec<(usize, String)> = Vec::new();

        if !self.page_enabled {
            batch.push(("Page.enable", json!({}), true));
            enable_page = true;
        }
        if !self.runtime_enabled {
            batch.push(("Runtime.enable", json!({}), true));
            enable_runtime = true;
        }
        if want_network && !self.network_enabled {
            batch.push(("Network.enable", json!({}), true));
            enable_network = true;
        }
        if !self.lifecycle_enabled {
            batch.push((
                "Page.setLifecycleEventsEnabled",
                json!({"enabled": true}),
                false,
            ));
            enable_lifecycle = true;
        }
        if launch.block_urls != self.applied_blocked_urls {
            if !launch.block_urls.is_empty() || !self.applied_blocked_urls.is_empty() {
                if !self.network_enabled && !enable_network {
                    batch.push(("Network.enable", json!({}), true));
                    enable_network = true;
                }
                batch.push((
                    "Network.setBlockedURLs",
                    json!({ "urls": launch.block_urls }),
                    true,
                ));
                update_blocks = true;
            }
        }
        let want_reduced_motion = launch.reduced_motion();
        if want_reduced_motion != self.reduced_motion_enabled {
            let features = if want_reduced_motion {
                json!([{ "name": "prefers-reduced-motion", "value": "reduce" }])
            } else {
                json!([])
            };
            batch.push((
                "Emulation.setEmulatedMedia",
                json!({ "features": features }),
                true,
            ));
            update_reduced_motion = true;
        }
        if self.current_viewport != Some(viewport) {
            batch.push((
                "Emulation.setDeviceMetricsOverride",
                json!({
                    "width": viewport.width,
                    "height": viewport.height,
                    "deviceScaleFactor": viewport.device_scale_factor,
                    "mobile": false
                }),
                true,
            ));
            update_viewport = true;
        }
        let replace_init_scripts = (self.init_scripts_dirty
            || !self.applied_init_scripts.is_empty())
            && (self.applied_init_scripts != init_scripts
                || self.init_script_ids.len() != self.applied_init_scripts.len());
        if replace_init_scripts {
            for id in &self.init_script_ids {
                batch.push((
                    "Page.removeScriptToEvaluateOnNewDocument",
                    json!({ "identifier": id }),
                    false,
                ));
            }
        }
        for script in init_scripts {
            let already_applied =
                !replace_init_scripts && self.applied_init_scripts.iter().any(|s| s == script);
            if !already_applied {
                let idx = batch.len();
                batch.push((
                    "Page.addScriptToEvaluateOnNewDocument",
                    json!({ "source": script }),
                    true,
                ));
                init_indices.push((idx, script.clone()));
            }
        }

        let results = self.call_batch(batch).await?;

        if enable_page {
            self.page_enabled = true;
        }
        if enable_runtime {
            self.runtime_enabled = true;
        }
        if enable_network {
            self.network_enabled = true;
        }
        if enable_lifecycle {
            self.lifecycle_enabled = true;
        }
        if replace_init_scripts {
            self.init_script_ids.clear();
            self.applied_init_scripts.clear();
        }
        self.init_scripts_dirty = false;
        if update_blocks {
            self.applied_blocked_urls = launch.block_urls.clone();
        }
        if update_viewport {
            self.current_viewport = Some(viewport);
        }
        for (idx, script) in init_indices {
            if let Some(id) = results
                .get(idx)
                .and_then(|v| v.as_ref())
                .and_then(|v| v.get("identifier"))
                .and_then(|v| v.as_str())
            {
                self.init_script_ids.push(id.to_string());
            }
            self.applied_init_scripts.push(script);
        }
        if update_reduced_motion {
            self.reduced_motion_enabled = want_reduced_motion;
            if want_reduced_motion {
                let _ = self.evaluate(REDUCED_MOTION_SCRIPT).await;
            }
        }
        Ok(())
    }

    pub async fn ensure_network_enabled(&mut self) -> Result<()> {
        if !self.network_enabled {
            self.call("Network.enable", json!({})).await?;
            self.network_enabled = true;
        }
        Ok(())
    }

    pub async fn set_blocked_urls(&mut self, urls: &[String]) -> Result<()> {
        self.ensure_network_enabled().await?;
        self.call("Network.setBlockedURLs", json!({ "urls": urls }))
            .await?;
        self.applied_blocked_urls = urls.to_vec();
        Ok(())
    }

    pub async fn enable_reduced_motion(&mut self) -> Result<()> {
        self.call(
            "Emulation.setEmulatedMedia",
            json!({
                "features": [{ "name": "prefers-reduced-motion", "value": "reduce" }]
            }),
        )
        .await?;
        self.reduced_motion_enabled = true;
        Ok(())
    }

    pub async fn ping(&mut self) -> Result<()> {
        self.call("Browser.getVersion", json!({})).await?;
        Ok(())
    }

    pub async fn page_targets(&mut self) -> Result<Vec<String>> {
        let result = self.call("Target.getTargets", json!({})).await?;
        let mut ids = Vec::new();
        if let Some(infos) = result.get("targetInfos").and_then(|v| v.as_array()) {
            for info in infos {
                let kind = info.get("type").and_then(|v| v.as_str()).unwrap_or("");
                if kind != "page" {
                    continue;
                }
                if let Some(id) = info.get("targetId").and_then(|v| v.as_str()) {
                    ids.push(id.to_string());
                }
            }
        }
        Ok(ids)
    }

    pub async fn create_page_target(&mut self) -> Result<String> {
        let created = self
            .call("Target.createTarget", json!({"url": "about:blank"}))
            .await?;
        created
            .get("targetId")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .ok_or_else(|| OsMiniError::Other("Chrome did not create a page target".into()))
    }

    pub async fn close_page_target(&mut self, target_id: &str) -> Result<()> {
        let _ = self
            .call("Target.closeTarget", json!({"targetId": target_id}))
            .await;
        Ok(())
    }

    pub async fn reset_warm_page(&mut self, keep_login: bool) -> Result<()> {
        let mut origins: Vec<String> = self.visited_origins.iter().cloned().collect();
        if let Some(origin) = crate::adapters::site_profiles::origin_from_url(&self.last_known_url)
        {
            if !origins.iter().any(|o| o == &origin) {
                origins.push(origin);
            }
        }
        if !self.page_enabled {
            let _ = self.call("Page.enable", json!({})).await;
            self.page_enabled = true;
        }
        // Navigate to an opaque-origin blank data URL so Chromium's site
        // isolation immediately swaps away from any busy WebGL/JS renderer
        // (~20-35 ms) instead of blocking ~1.2-1.7 s on same-process about:blank
        // teardown while tearing down the old renderer in the background.
        // Registered init scripts are marked dirty and reconciled lazily in
        // prepare_page_for: identical init_scripts across back-to-back calls
        // avoid a ~350 ms post-swap renderer IPC round trip, while differing or
        // empty init_scripts remove all stale scripts before navigation.
        self.navigate_and_wait(BLANK_RESET_URL, WaitUntil::Load, 5_000)
            .await?;

        let mut batch: Vec<(&str, Value, bool)> = Vec::new();
        if !self.applied_blocked_urls.is_empty() {
            batch.push(("Network.setBlockedURLs", json!({ "urls": [] }), false));
        }
        if self.fetch_enabled {
            batch.push(("Fetch.disable", json!({}), false));
        }
        if !keep_login {
            batch.push(("Network.clearBrowserCookies", json!({}), false));
            // Clear site state WITHOUT clearing shader_cache (which "all" includes),
            // so compiled GPU/WebGL shader pipelines survive between warm shots.
            const SITE_STORAGE_TYPES: &str =
                "cookies,file_systems,indexeddb,local_storage,websql,service_workers,cache_storage";
            for origin in origins {
                if !origin.starts_with("https://") && !origin.starts_with("http://") {
                    continue;
                }
                batch.push((
                    "Storage.clearDataForOrigin",
                    json!({"origin": origin, "storageTypes": SITE_STORAGE_TYPES}),
                    false,
                ));
            }
        }
        if self.reduced_motion_enabled {
            batch.push(("Emulation.setEmulatedMedia", json!({"features": []}), false));
        }
        // Keep current_viewport set on the page so the next warm call with the
        // same viewport skips Emulation.setDeviceMetricsOverride completely; if
        // the next call requests a different viewport, prepare_page_for updates it.
        let _ = self.call_batch(batch).await?;

        self.init_scripts_dirty = !self.init_script_ids.is_empty() || !self.applied_init_scripts.is_empty();
        self.applied_blocked_urls.clear();
        self.fetch_enabled = false;
        self.url_overrides.clear();
        self.applied_override_patterns.clear();
        self.fetch_pending.clear();
        self.reduced_motion_enabled = false;
        self.visited_origins.clear();
        self.last_known_url = BLANK_RESET_URL.into();
        self.reset_lifecycle();
        Ok(())
    }

    pub async fn set_viewport(&mut self, viewport: Viewport) -> Result<()> {
        if self.current_viewport == Some(viewport) {
            return Ok(());
        }
        self.call(
            "Emulation.setDeviceMetricsOverride",
            json!({
                "width": viewport.width,
                "height": viewport.height,
                "deviceScaleFactor": viewport.device_scale_factor,
                "mobile": false
            }),
        )
        .await?;
        self.current_viewport = Some(viewport);
        Ok(())
    }

    pub async fn add_init_script(&mut self, source: &str) -> Result<Value> {
        let result = self
            .call(
                "Page.addScriptToEvaluateOnNewDocument",
                json!({ "source": source }),
            )
            .await?;
        if let Some(id) = result.get("identifier").and_then(|v| v.as_str()) {
            self.init_script_ids.push(id.to_string());
        }
        if !self.applied_init_scripts.iter().any(|s| s == source) {
            self.applied_init_scripts.push(source.to_string());
        }
        Ok(result)
    }

    pub async fn navigate_and_wait(
        &mut self,
        url: &str,
        wait_until: WaitUntil,
        timeout_ms: u64,
    ) -> Result<Value> {
        if wait_until == WaitUntil::NetworkIdle {
            self.ensure_network_enabled().await?;
        }
        self.reset_lifecycle();
        let result = self.call("Page.navigate", json!({"url": url})).await?;
        if let Some(error) = result.get("errorText").and_then(|v| v.as_str()) {
            if !error.is_empty() {
                return Err(OsMiniError::Other(format!("navigation failed: {error}")));
            }
        }
        self.wait_until(wait_until, timeout_ms).await?;
        self.set_last_known_url(url.to_string());
        Ok(result)
    }

    pub async fn wait_until(&mut self, wait_until: WaitUntil, timeout_ms: u64) -> Result<()> {
        let timeout_ms = timeout_ms.max(1);
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        loop {
            if self.lifecycle_ready(wait_until) {
                return Ok(());
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(OsMiniError::Timeout(timeout_ms));
            }
            let slice = remaining.min(Duration::from_millis(50));
            match tokio::time::timeout(slice, self.recv_value()).await {
                Ok(Ok(value)) => {
                    if value.get("id").is_some() {
                        continue;
                    }
                    self.note_event(&value);
                }
                Ok(Err(err)) => return Err(err),
                Err(_) => {}
            }
        }
    }

    fn lifecycle_ready(&self, wait_until: WaitUntil) -> bool {
        match wait_until {
            WaitUntil::DomContentLoaded => self.saw_dom_content,
            WaitUntil::Load => self.saw_load,
            WaitUntil::NetworkIdle => {
                self.saw_load
                    && self.inflight.is_empty()
                    && self.last_network_activity.elapsed()
                        >= Duration::from_millis(NETWORK_IDLE_MS)
            }
        }
    }

    pub async fn evaluate(&mut self, expression: &str) -> Result<Value> {
        let result = self
            .call(
                "Runtime.evaluate",
                json!({
                    "expression": expression,
                    "returnByValue": true,
                    "awaitPromise": true
                }),
            )
            .await?;
        if let Some(exc) = result.get("exceptionDetails") {
            return Err(OsMiniError::Other(format!("JavaScript error: {exc}")));
        }
        Ok(result
            .get("result")
            .and_then(|r| r.get("value"))
            .cloned()
            .unwrap_or(Value::Null))
    }

    pub async fn capture_png(&mut self) -> Result<Vec<u8>> {
        self.capture_screenshot("png", None).await
    }

    pub async fn capture_jpeg(&mut self, quality: u8) -> Result<Vec<u8>> {
        self.capture_screenshot("jpeg", Some(quality)).await
    }

    async fn capture_screenshot(&mut self, format: &str, quality: Option<u8>) -> Result<Vec<u8>> {
        let mut params = json!({"format": format});
        if format == "png" {
            params["optimizeForSpeed"] = json!(true);
        }
        if let Some(quality) = quality {
            params["quality"] = json!(quality);
        }
        // On ultra-fast local loads, the GPU compositor surface may not have committed
        // its very first frame yet when Page.captureScreenshot arrives right after load.
        // Retry transient "Unable to capture screenshot" errors with a short backoff.
        let backoffs_ms = [20u64, 40, 80, 150, 250];
        let mut attempt = 0usize;
        let shot = loop {
            match self.call("Page.captureScreenshot", params.clone()).await {
                Ok(shot) => break shot,
                Err(err)
                    if attempt < backoffs_ms.len()
                        && err.to_string().contains("Unable to capture screenshot") =>
                {
                    sleep(Duration::from_millis(backoffs_ms[attempt])).await;
                    attempt += 1;
                }
                Err(err) => return Err(err),
            }
        };
        let data = shot
            .get("data")
            .and_then(|v| v.as_str())
            .ok_or_else(|| OsMiniError::Other("screenshot missing data".into()))?;
        base64::engine::general_purpose::STANDARD
            .decode(data)
            .map_err(|e| OsMiniError::Invalid(format!("screenshot decode failed: {e}")))
    }

    pub async fn current_url(&mut self) -> Result<String> {
        let value = self.evaluate("location.href").await?;
        Ok(value.as_str().unwrap_or("").to_string())
    }

    pub async fn print_pdf(&mut self) -> Result<Vec<u8>> {
        let pdf = self
            .call(
                "Page.printToPDF",
                json!({"printBackground": true, "preferCSSPageSize": true}),
            )
            .await?;
        let data = pdf
            .get("data")
            .and_then(|v| v.as_str())
            .ok_or_else(|| OsMiniError::Other("pdf missing data".into()))?;
        base64::engine::general_purpose::STANDARD
            .decode(data)
            .map_err(|e| OsMiniError::Invalid(format!("pdf decode failed: {e}")))
    }
}

pub struct InteractContext<'a> {
    pub home: &'a Path,
    pub max_output_bytes: usize,
    pub vfs: &'a Vfs,
    pub resolve_html: &'a (dyn Fn(&str) -> Result<PathBuf> + Send + Sync),
    /// Writes step `output_host` files; returns the host path written.
    pub write_host: Option<&'a (dyn Fn(&str, &[u8]) -> Result<String> + Send + Sync)>,
    /// Request overrides with their file bodies already loaded.
    pub url_overrides: &'a [LoadedOverride],
}

impl InteractContext<'_> {
    /// Write `output` (session VFS) and/or `output_host` (host path) for a step.
    /// Returns the VFS output (if any) and the host path written (if any).
    fn write_step_output(
        &self,
        step: &BrowserStep,
        default_vfs: Option<&str>,
        bytes: &[u8],
    ) -> Result<(Option<String>, Option<String>)> {
        let host = match step.output_host.as_deref().filter(|p| !p.trim().is_empty()) {
            Some(raw) => {
                let write = self.write_host.ok_or_else(|| {
                    OsMiniError::Policy("output_host is not available here".into())
                })?;
                Some(write(raw, bytes)?)
            }
            None => None,
        };
        let vfs_path = step
            .output
            .clone()
            .or_else(|| host.is_none().then(|| default_vfs.map(str::to_owned)).flatten());
        if let Some(path) = &vfs_path {
            self.vfs.write(path, bytes)?;
        }
        Ok((vfs_path, host))
    }
}

fn first_navigation_before_dom_access(
    ctx: &InteractContext<'_>,
    steps: &[BrowserStep],
) -> Result<Option<String>> {
    for step in steps {
        match step.action.as_str() {
            "navigate" => return Ok(Some(resolve_navigate_target(ctx, step)?)),
            "set_viewport"
            | "init_script"
            | "evaluate_on_new_document"
            | "list_tabs"
            | "close_tab" => continue,
            _ => return Ok(None),
        }
    }
    Ok(None)
}

fn storage_path(step: &BrowserStep) -> Result<&str> {
    let path = if step.action == "save_storage" {
        step.output.as_deref().or(step.output_host.as_deref())
    } else {
        step.path.as_deref().or(step.output.as_deref())
    };
    path.filter(|s| !s.trim().is_empty())
        .ok_or_else(|| OsMiniError::Invalid(format!("{} requires an output path", step.action)))
}

pub fn empty_logs(options: &InteractOptions) -> Value {
    capture::Capture::default().take(options)
}

#[derive(Default)]
pub struct Progress {
    pub results: Vec<StepResult>,
    pub outputs: Vec<String>,
    pub dom: String,
}

impl CdpClient {
    pub fn take_logs(&mut self, options: &InteractOptions) -> Value {
        self.capture.take(options)
    }
    async fn drain_events(&mut self) {
        self.collect_until(Instant::now() + Duration::from_millis(3))
            .await;
    }
    pub(crate) async fn collect_until(&mut self, until: Instant) {
        // Keep reading while overrides are active so paused requests are answered.
        if !self.capture.console_enabled && !self.capture.network_enabled && !self.fetch_enabled {
            tokio::time::sleep_until(until).await;
            return;
        }
        while Instant::now() < until {
            match tokio::time::timeout_at(until, self.recv_value()).await {
                Ok(Ok(event)) => self.note_event(&event),
                Ok(Err(_)) => {
                    tokio::time::sleep_until(until).await;
                    break;
                }
                Err(_) => break,
            }
        }
    }
}

pub async fn run_steps(
    client: &mut CdpClient,
    ctx: &InteractContext<'_>,
    steps: &[BrowserStep],
    options: &InteractOptions,
    progress: &mut Progress,
    deadline: Option<Instant>,
) -> Result<()> {
    if !options.live_tab {
        client.capture = Default::default();
    }
    client.capture.console_enabled = options.console_log || options.live_tab;
    client.capture.network_enabled = options.network_log || options.live_tab;
    if options.live_tab && (options.console_log || options.network_log) {
        client.drain_events().await;
    }
    let need_network = client.capture.network_enabled
        || options.wait_until == WaitUntil::NetworkIdle
        || !options.launch.block_urls.is_empty()
        || steps.iter().any(|step| {
            step.action == "navigate"
                && step
                    .wait_until
                    .as_deref()
                    .and_then(|raw| WaitUntil::parse(Some(raw)).ok())
                    == Some(WaitUntil::NetworkIdle)
        });
    let need_about_blank = client.last_known_url() == BLANK_RESET_URL
        && first_navigation_before_dom_access(ctx, steps)?.is_none();
    client
        .prepare_page_for(
            options.viewport,
            &options.init_scripts,
            &options.launch,
            need_network,
        )
        .await?;
    // Install (or update/remove) request overrides before any navigation so
    // the document and early scripts can be served from local files.
    client.set_url_overrides(ctx.url_overrides.to_vec()).await?;
    // If the warm tab was reset via BLANK_RESET_URL and the caller executes
    // steps without a leading navigate, land on about:blank AFTER prepare_page_for
    // reconciles stale init scripts so prior call scripts do not run on about:blank.
    if need_about_blank {
        client
            .navigate_and_wait("about:blank", WaitUntil::DomContentLoaded, 5_000)
            .await?;
    }
    let Progress {
        results,
        outputs,
        dom: last_dom,
    } = progress;
    let nav_timeout = options.nav_timeout_ms();

    for step in steps {
        let step_started = Instant::now();
        if deadline.is_some_and(|d| step_started >= d) {
            break;
        }
        match step.action.as_str() {
            "sample" => {
                let interval = step.interval_ms.unwrap_or(250);
                let count = step.count.unwrap_or(500);
                results.push(ok_step(
                    step,
                    Some(json!({"samples":[],"interval_ms":interval,"count":0})),
                    None,
                ));
                let result = results.last_mut().unwrap();
                let series = result.value.as_mut().unwrap();
                for n in 0..count {
                    let target = n.saturating_mul(interval);
                    if step.duration_ms.is_some_and(|ms| target >= ms) {
                        break;
                    }
                    if n > 0 {
                        let due = step_started
                            .checked_add(Duration::from_millis(target))
                            .ok_or_else(|| {
                                OsMiniError::Invalid("sample interval out of range".into())
                            })?;
                        client.collect_until(due).await;
                    }
                    let t = if n == 0 {
                        0
                    } else {
                        step_started.elapsed().as_millis() as u64
                    };
                    if deadline.is_some_and(|d| Instant::now() >= d)
                        || step.duration_ms.is_some_and(|ms| t >= ms)
                    {
                        break;
                    }
                    let value = client
                        .evaluate(step.expression.as_deref().unwrap())
                        .await
                        .unwrap_or_else(|e| json!({"error":e.to_string()}));
                    series["samples"]
                        .as_array_mut()
                        .unwrap()
                        .push(json!([t, value]));
                    series["count"] = json!(n + 1);
                    result.duration_ms = Some(step_started.elapsed().as_millis() as u64);
                }
            }
            "save_storage" | "restore_storage" => {
                let path = storage_path(step)?;
                let save = step.action == "save_storage";
                let state = if save {
                    Value::Null
                } else {
                    let value: Value = serde_json::from_slice(&ctx.vfs.read(path)?)?;
                    if !value.is_object() {
                        return Err(OsMiniError::Invalid("Invalid storage snapshot".into()));
                    }
                    value
                };
                let expression = format!(
                    "{}(JSON.parse({}),{})",
                    include_str!("cdp/storage.js"),
                    json!(state.to_string()),
                    json!(step.origin)
                );
                let mut response = client.evaluate(&expression).await?;
                let (mut vfs_out, mut host_out) = (None, None);
                if save {
                    let bytes = serde_json::to_vec(&response["state"])?;
                    (vfs_out, host_out) = ctx.write_step_output(step, None, &bytes)?;
                    outputs.extend(vfs_out.clone());
                    response["summary"]["output"] = json!(vfs_out);
                    if let Some(host) = &host_out {
                        response["summary"]["output_host"] = json!(host);
                    }
                } else {
                    response["summary"]["output"] = json!(path);
                }
                let mut result = ok_step(step, Some(response["summary"].take()), vfs_out.take());
                result.output_host = host_out.take();
                results.push(result);
            }
            "navigate" => {
                let target = resolve_navigate_target(ctx, step)?;
                let wait_until = match &step.wait_until {
                    Some(raw) => WaitUntil::parse(Some(raw))?,
                    None => options.wait_until,
                };
                let force_reload = step.force_reload.unwrap_or(options.force_reload);
                let skipped = if options.live_tab && !force_reload {
                    let known = client.last_known_url().to_string();
                    let current = if !is_blank_url(&known) {
                        known
                    } else {
                        client.current_url().await.unwrap_or_default()
                    };
                    should_skip_navigate(options.live_tab, force_reload, &current, &target)
                } else {
                    false
                };
                if !skipped {
                    client
                        .navigate_and_wait(&target, wait_until, nav_timeout)
                        .await?;
                    let wait = step.ms.unwrap_or(options.wait_ms);
                    if wait > 0 {
                        client
                            .collect_until(Instant::now() + Duration::from_millis(wait))
                            .await;
                    }
                }
                if step.wait_stable.unwrap_or(options.launch.wait_stable) {
                    let timeout = step
                        .timeout_ms
                        .unwrap_or(options.launch.wait_stable_timeout_ms);
                    wait_for_stable_frame(client, timeout).await?;
                }
                results.push(StepResult {
                    action: step.action.clone(),
                    ok: true,
                    value: Some(json!({
                        "url": target,
                        "wait_until": wait_until.as_str(),
                        "skipped_navigate": skipped
                    })),
                    output: None,
                    output_host: None,
                    duration_ms: None,
                });
            }
            "wait_ms" | "wait" => {
                let ms = step
                    .ms
                    .unwrap_or(0)
                    .min(crate::adapters::browser::MAX_WAIT_MS);
                // Sleep on the Rust host so a busy page cannot stretch the wait.
                if ms > 0 {
                    client
                        .collect_until(Instant::now() + Duration::from_millis(ms))
                        .await;
                }
                results.push(ok_step(step, None, None));
            }
            "wait_stable" => {
                let timeout = step
                    .timeout_ms
                    .or(step.ms)
                    .unwrap_or(options.launch.wait_stable_timeout_ms);
                let interval = step.interval_ms.unwrap_or(WAIT_STABLE_INTERVAL_MS);
                let value = wait_for_stable_frame_with(client, timeout, interval).await?;
                results.push(ok_step(step, Some(value), None));
            }
            "list_tabs" | "close_tab" => {
                results.push(ok_step(
                    step,
                    Some(json!({"action": step.action, "handled": "pool"})),
                    None,
                ));
            }
            "wait_for_selector" => {
                let selector = step.selector.clone().unwrap_or_default();
                let timeout = step.timeout_ms.unwrap_or(if options.explicit_timeout {
                    options.timeout_ms
                } else {
                    5_000
                });
                let polling = WaitPolling::parse(step.polling.as_ref(), step.interval_ms)?;
                wait_for_selector_with(client, &selector, timeout, polling).await?;
                results.push(ok_step(
                    step,
                    Some(json!({"selector": selector, "polling": polling.as_str()})),
                    None,
                ));
            }
            "wait_for" => {
                let expression = step_expression(step);
                let timeout = step.timeout_ms.unwrap_or(if options.explicit_timeout {
                    options.timeout_ms
                } else {
                    5_000
                });
                let polling = WaitPolling::parse(step.polling.as_ref(), step.interval_ms)?;
                wait_for_expression_with(client, &expression, timeout, polling).await?;
                results.push(ok_step(
                    step,
                    Some(json!({"expression": expression, "polling": polling.as_str()})),
                    None,
                ));
            }
            "page_map" | "observe" => {
                let map = capture_page_map(client).await?;
                let mut value = crate::adapters::page_map::page_map_payload(&map);
                if step.action == "observe" || step.check_blank == Some(true) {
                    let png = client.capture_png().await?;
                    let blank = crate::adapters::visual::blank_frame_check(&png)?;
                    if let Some(obj) = value.as_object_mut() {
                        obj.insert("blank".into(), serde_json::to_value(&blank)?);
                    }
                }
                results.push(ok_step(step, Some(value), None));
            }
            "press" | "key_press" | "key" | "hover" | "scroll" | "upload" | "download" => {
                let result = input::run(client, ctx, step).await?;
                if let Some(path) = &result.output { outputs.push(path.clone()); }
                results.push(result);
            }
            "click" | "click_ref" | "wait_enabled" => {
                if step_ref(step).is_some() && step.selector.as_deref().unwrap_or("").is_empty() {
                    ensure_page_map(client).await?;
                }
                let selector = if step.selector.is_none() && step.text.is_some() {
                    String::new()
                } else {
                    resolve_step_selector(step)?
                };
                if step.action == "wait_enabled" || step.wait_enabled {
                    let expr = format!("!!({})", input::enabled_element(step, &selector));
                    wait_for_expression_with(
                        client,
                        &expr,
                        step.timeout_ms.unwrap_or(options.timeout_ms),
                        WaitPolling::parse(step.polling.as_ref(), step.interval_ms)?,
                    )
                    .await?;
                }
                if step.action != "wait_enabled" {
                    input::pointer(client, step, Some(&selector)).await?;
                }
                let mut value = json!({"selector": selector, "ref": step_ref(step)});
                if step.return_map == Some(true) {
                    let map = capture_page_map(client).await?;
                    value["page_map"] = crate::adapters::page_map::page_map_payload(&map);
                }
                results.push(ok_step(step, Some(value), None));
            }
            "type" | "type_ref" => {
                if step_ref(step).is_some() && step.selector.as_deref().unwrap_or("").is_empty() {
                    ensure_page_map(client).await?;
                }
                let selector = resolve_step_selector(step)?;
                let text = crate::adapters::page_map::text_from_type_ref(
                    step.type_ref.as_ref(),
                    step.text.as_deref(),
                )
                .unwrap_or_default();
                let typed = input::replace(client, &selector, &text).await?;
                let mut value =
                    json!({"selector": selector, "ref": step_ref(step), "value": typed});
                if step.return_map == Some(true) {
                    let map = capture_page_map(client).await?;
                    value["page_map"] = crate::adapters::page_map::page_map_payload(&map);
                }
                results.push(ok_step(step, Some(value), None));
            }
            "eval_js" => {
                let expression = step.expression.clone().unwrap_or_default();
                let value = client.evaluate(&expression).await?;
                results.push(ok_step(step, Some(value), None));
            }
            "init_script" | "evaluate_on_new_document" => {
                let source = step_expression(step);
                let value = client.add_init_script(&source).await?;
                results.push(ok_step(step, Some(value), None));
            }
            "set_viewport" => {
                let viewport = Viewport::new(
                    step.width.unwrap_or(options.viewport.width),
                    step.height.unwrap_or(options.viewport.height),
                    step.device_scale_factor
                        .unwrap_or(options.viewport.device_scale_factor),
                )?;
                client.set_viewport(viewport).await?;
                results.push(ok_step(
                    step,
                    Some(json!({
                        "width": viewport.width,
                        "height": viewport.height,
                        "device_scale_factor": viewport.device_scale_factor
                    })),
                    None,
                ));
            }
            "screenshot" => {
                if step.wait_stable.unwrap_or(false) || options.launch.wait_stable {
                    let timeout = step
                        .timeout_ms
                        .unwrap_or(options.launch.wait_stable_timeout_ms);
                    wait_for_stable_frame(client, timeout).await?;
                }
                let bytes = client.capture_png().await?;
                let (output, host_out) =
                    ctx.write_step_output(step, Some("screenshot.png"), &bytes)?;
                outputs.extend(output.clone());
                let mut value = json!({});
                if step.check_blank == Some(true) {
                    value["blank"] =
                        serde_json::to_value(crate::adapters::visual::blank_frame_check(&bytes)?)?;
                }
                if let Some(previous) = &step.diff_against {
                    if let Ok(before) = ctx.vfs.read(previous) {
                        let diff = crate::adapters::visual::visual_diff(&before, &bytes, false)?;
                        value["diff"] = serde_json::to_value(&diff)?;
                    }
                }
                let payload = if value.as_object().map(|o| o.is_empty()).unwrap_or(true) {
                    None
                } else {
                    Some(value)
                };
                let mut result = ok_step(step, payload, output);
                result.output_host = host_out;
                results.push(result);
            }
            "dump_dom" => {
                let html = client
                    .evaluate("document.documentElement ? document.documentElement.outerHTML : ''")
                    .await?;
                *last_dom = html.as_str().unwrap_or("").to_string();
                let (output_name, host_out) =
                    ctx.write_step_output(step, None, last_dom.as_bytes())?;
                outputs.extend(output_name.clone());
                let mut result = ok_step(step, Some(json!(last_dom)), output_name);
                result.output_host = host_out;
                results.push(result);
            }
            _ => unreachable!(),
        }
        if let Some(last) = results.last_mut() {
            last.duration_ms = Some(step_started.elapsed().as_millis() as u64);
        }
    }
    if options.console_log || options.network_log {
        client.drain_events().await;
    }
    if client.url_overrides_active() {
        // Answer any request paused while the last step finished.
        client.flush_fetch_pending().await?;
    }
    Ok(())
}

pub async fn host_sleep_ms(ms: u64) {
    if ms > 0 {
        sleep(Duration::from_millis(ms)).await;
    }
}

pub fn frames_are_stable(previous: &[u8], current: &[u8]) -> bool {
    if previous == current {
        return !current.is_empty();
    }
    match crate::adapters::visual::visual_diff(previous, current, false) {
        Ok(report) => {
            report.dimensions_match && report.changed_percent <= WAIT_STABLE_MATCH_PERCENT
        }
        Err(_) => false,
    }
}

pub fn frame_looks_blank(png: &[u8]) -> bool {
    if png.is_empty() {
        return true;
    }
    match crate::adapters::visual::blank_frame_check(png) {
        Ok(report) => report.is_blank,
        // Stub browsers may return non-PNG bytes; treat those as drawn frames.
        Err(_) => false,
    }
}

pub fn wait_stable_hash_script() -> &'static str {
    r#"(() => {
  const marker = 'osminiai-wait-stable';
  const fnv = (bytes) => {
    let hash = 0x811c9dc5;
    for (let i = 0; i < bytes.length; i++) {
      hash ^= bytes[i];
      hash = Math.imul(hash, 0x01000193);
    }
    return (hash >>> 0).toString(16);
  };
  const canvases = Array.from(document.querySelectorAll('canvas'));
  const visible = canvases.find((canvas) => {
    const rect = canvas.getBoundingClientRect();
    return canvas.width > 0 && canvas.height > 0 && rect.width > 0 && rect.height > 0;
  });
  if (visible) {
    try {
      const off = document.createElement('canvas');
      off.width = 64;
      off.height = 48;
      const ctx = off.getContext('2d', { willReadFrequently: true });
      ctx.drawImage(visible, 0, 0, 64, 48);
      const data = ctx.getImageData(0, 0, 64, 48).data;
      let sum = 0;
      let nonzero = 0;
      for (let i = 0; i < data.length; i += 4) {
        const v = data[i] + data[i + 1] + data[i + 2];
        sum += v;
        if (v > 12) nonzero += 1;
      }
      const mean = sum / (64 * 48);
      return {
        marker,
        method: 'canvas-hash',
        hash: fnv(data),
        mean,
        blank: nonzero < 8,
        tainted: false
      };
    } catch (e) {
      // Cross-origin canvas pixels cannot be read; fall through to a DOM hash.
    }
  }
  const ready = document.readyState || '';
  const text = (document.body && document.body.innerText) ? document.body.innerText : '';
  const images = Array.from(document.images || []);
  const loaded = images.filter((img) => img.complete).length;
  const nodes = Array.from(document.querySelectorAll('body *')).slice(0, 80);
  const rects = nodes.map((el) => {
    const r = el.getBoundingClientRect();
    return [Math.round(r.x), Math.round(r.y), Math.round(r.width), Math.round(r.height)].join(',');
  }).join('|');
  const payload = [ready, text.length, loaded, images.length, rects].join('#');
  let hash = 0x811c9dc5;
  for (let i = 0; i < payload.length; i++) {
    hash ^= payload.charCodeAt(i);
    hash = Math.imul(hash, 0x01000193);
  }
  return {
    marker,
    method: 'dom-hash',
    hash: (hash >>> 0).toString(16),
    mean: text.length,
    blank: ready !== 'complete' && text.length === 0,
    tainted: !!visible
  };
})()"#
}

#[derive(Debug, Clone)]
pub struct FrameHash {
    pub method: String,
    pub hash: String,
    pub mean: f64,
    pub blank: bool,
}

pub fn parse_frame_hash(value: &Value) -> Option<FrameHash> {
    let obj = value.as_object()?;
    let method = obj.get("method")?.as_str()?.to_string();
    if method != "canvas-hash" && method != "dom-hash" {
        return None;
    }
    Some(FrameHash {
        method,
        hash: obj.get("hash")?.as_str()?.to_string(),
        mean: obj.get("mean").and_then(|v| v.as_f64()).unwrap_or(0.0),
        blank: obj.get("blank").and_then(|v| v.as_bool()).unwrap_or(false),
    })
}

pub fn hashes_are_stable(previous: &FrameHash, current: &FrameHash) -> bool {
    if current.blank {
        return false;
    }
    if previous.hash == current.hash {
        return true;
    }
    (previous.mean - current.mean).abs() <= WAIT_STABLE_MEAN_DELTA
}

pub fn choose_wait_stable_fallback(
    hash: Option<&FrameHash>,
    evaluate_failed: bool,
) -> &'static str {
    if evaluate_failed {
        return "cdp-jpeg";
    }
    match hash.map(|h| h.method.as_str()) {
        Some("canvas-hash") => "canvas-hash",
        Some("dom-hash") => "dom-hash",
        _ => "cdp-jpeg",
    }
}

pub async fn wait_for_stable_frame(client: &mut CdpClient, timeout_ms: u64) -> Result<Value> {
    wait_for_stable_frame_with(client, timeout_ms, WAIT_STABLE_INTERVAL_MS).await
}

pub async fn wait_for_stable_frame_with(
    client: &mut CdpClient,
    timeout_ms: u64,
    interval_ms: u64,
) -> Result<Value> {
    let timeout_ms = timeout_ms.max(1);
    let interval_ms = interval_ms.max(1);
    let started = Instant::now();
    let deadline = started + Duration::from_millis(timeout_ms);
    let mut previous_hash: Option<FrameHash> = None;
    let mut previous_jpeg: Option<Vec<u8>> = None;
    let mut polls = 0u32;
    let mut consecutive = 0u32;
    loop {
        polls += 1;
        let method = match client.evaluate(wait_stable_hash_script()).await {
            Ok(value) => {
                if let Some(hash) = parse_frame_hash(&value) {
                    let method = if hash.method == "canvas-hash" {
                        "canvas-hash"
                    } else {
                        "dom-hash"
                    };
                    if !hash.blank {
                        if let Some(prev) = previous_hash.as_ref() {
                            if hashes_are_stable(prev, &hash) {
                                consecutive += 1;
                            } else {
                                consecutive = 0;
                            }
                            if consecutive >= 1 {
                                return Ok(json!({
                                    "stable": true,
                                    "method": method,
                                    "polls": polls,
                                    "duration_ms": started.elapsed().as_millis() as u64
                                }));
                            }
                        }
                    } else {
                        consecutive = 0;
                    }
                    previous_hash = Some(hash);
                    previous_jpeg = None;
                    method
                } else if jpeg_poll_stable(client, &mut previous_jpeg).await? {
                    return Ok(json!({
                        "stable": true,
                        "method": "cdp-jpeg",
                        "polls": polls,
                        "duration_ms": started.elapsed().as_millis() as u64
                    }));
                } else {
                    "cdp-jpeg"
                }
            }
            Err(_) => {
                if jpeg_poll_stable(client, &mut previous_jpeg).await? {
                    return Ok(json!({
                        "stable": true,
                        "method": "cdp-jpeg",
                        "polls": polls,
                        "duration_ms": started.elapsed().as_millis() as u64
                    }));
                }
                "cdp-jpeg"
            }
        };
        if Instant::now() >= deadline {
            return Ok(json!({
                "stable": false,
                "method": method,
                "polls": polls,
                "duration_ms": started.elapsed().as_millis() as u64
            }));
        }
        sleep(Duration::from_millis(interval_ms)).await;
    }
}

async fn jpeg_poll_stable(client: &mut CdpClient, previous: &mut Option<Vec<u8>>) -> Result<bool> {
    let frame = match client.capture_jpeg(40).await {
        Ok(bytes) => bytes,
        Err(_) => client.capture_png().await?,
    };
    let blank = frame_looks_blank(&frame) && frame.starts_with(&[0x89, b'P', b'N', b'G']);
    let stable = if !blank {
        previous
            .as_ref()
            .map(|prev| frames_are_stable(prev, &frame) || prev == &frame)
            .unwrap_or(false)
    } else {
        false
    };
    *previous = Some(frame);
    Ok(stable)
}

async fn capture_page_map(
    client: &mut CdpClient,
) -> Result<Vec<crate::adapters::page_map::PageMapElement>> {
    let value = client
        .evaluate(crate::adapters::page_map::PAGE_MAP_JS)
        .await?;
    crate::adapters::page_map::parse_page_map_value(&value)
}

async fn ensure_page_map(client: &mut CdpClient) -> Result<()> {
    let ready = client
        .evaluate("!!(window.__osminiaiPageMap && window.__osminiaiPageMap.length)")
        .await?;
    if !json_truthy(&ready) {
        let _ = capture_page_map(client).await?;
    }
    Ok(())
}

fn resolve_step_selector(step: &BrowserStep) -> Result<String> {
    if let Some(selector) = step.selector.as_deref().filter(|s| !s.is_empty()) {
        return Ok(selector.to_string());
    }
    if let Some(ref_id) = step_ref(step) {
        return Ok(crate::adapters::page_map::selector_for_ref(ref_id));
    }
    Err(OsMiniError::Invalid(
        "this step needs a selector or a page-map ref".into(),
    ))
}

pub async fn extract_page_map(
    client: &mut CdpClient,
) -> Result<Vec<crate::adapters::page_map::PageMapElement>> {
    capture_page_map(client).await
}

fn ok_step(step: &BrowserStep, value: Option<Value>, output: Option<String>) -> StepResult {
    StepResult {
        action: step.action.clone(),
        ok: true,
        value,
        output,
        output_host: None,
        duration_ms: None,
    }
}

fn resolve_navigate_target(ctx: &InteractContext<'_>, step: &BrowserStep) -> Result<String> {
    if let Some(url) = &step.url {
        if url.starts_with("http://")
            || url.starts_with("https://")
            || url.starts_with("file:")
            || url == "about:blank"
        {
            return Ok(url.clone());
        }
        return Err(OsMiniError::Invalid(
            "url must be http(s), file://, or about:blank".into(),
        ));
    }
    if let Some(path) = &step.html_path {
        let resolved = (ctx.resolve_html)(path)?;
        return Ok(file_url(&resolved));
    }
    Err(OsMiniError::Invalid(
        "navigate requires url or html_path".into(),
    ))
}

async fn wait_for_selector_with(
    client: &mut CdpClient,
    selector: &str,
    timeout_ms: u64,
    polling: WaitPolling,
) -> Result<()> {
    let expr = format!(
        "!!document.querySelector({})",
        serde_json::to_string(selector)?
    );
    wait_for_expression_with(client, &expr, timeout_ms, polling).await
}

pub(crate) fn is_recoverable_wait_error(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    lower.contains("execution context was destroyed")
        || lower.contains("cannot find context with specified id")
        || lower.contains("cannot find default execution context")
        || lower.contains("inspected target navigated or closed")
        || lower.contains("promise was collected")
}

pub(crate) fn build_inpage_wait_script(
    expression: &str,
    polling: WaitPolling,
    timeout_ms: u64,
) -> String {
    let cleaned = expression.trim();
    let cleaned = cleaned.strip_suffix(';').unwrap_or(cleaned).trim();
    let use_mutation = matches!(polling, WaitPolling::Mutation);
    format!(
        r#"(async () => {{
  const __osminiai_eval = () => (
{cleaned}
  );
  const __osminiai_start = performance.now();
  const __osminiai_timeout = {timeout_ms};
  const __osminiai_deadline = __osminiai_start + __osminiai_timeout;
  const __osminiai_err = (__e) => ({{
    __osminiaiWait: true,
    status: 'error',
    message: (__e && (__e.stack || __e.message)) ? String(__e.stack || __e.message) : String(__e)
  }});
  let __osminiai_initial_async = false;
  try {{
    const __raw0 = __osminiai_eval();
    if (__raw0 && typeof __raw0.then === 'function') {{
      __osminiai_initial_async = true;
      if (await __raw0) return {{ __osminiaiWait: true, status: 'ok' }};
    }} else if (__raw0) {{
      return {{ __osminiaiWait: true, status: 'ok' }};
    }}
  }} catch (__e) {{
    return __osminiai_err(__e);
  }}
  if (__osminiai_timeout <= 0 || performance.now() >= __osminiai_deadline) {{
    return {{ __osminiaiWait: true, status: 'timeout' }};
  }}
  return await new Promise((__resolve) => {{
    let __done = false;
    let __checking = false;
    let __rafId = 0;
    let __timerId = 0;
    let __pollTimerId = 0;
    let __observer = null;
    const __finish = (__res) => {{
      if (__done) return;
      __done = true;
      if (__timerId) clearTimeout(__timerId);
      if (__pollTimerId) clearTimeout(__pollTimerId);
      if (__rafId && typeof cancelAnimationFrame === 'function') cancelAnimationFrame(__rafId);
      if (__observer) {{ try {{ __observer.disconnect(); }} catch (_) {{}} }}
      __resolve(__res);
    }};
    const __scheduleNext = () => {{
      if (__done || {use_mutation}) return;
      if (typeof requestAnimationFrame === 'function') {{
        __rafId = requestAnimationFrame(__step);
      }} else {{
        __pollTimerId = setTimeout(__step, 16);
      }}
    }};
    const __step = () => {{
      if (__done || __checking) return;
      __checking = true;
      try {{
        const __raw = __osminiai_eval();
        if (__raw && typeof __raw.then === 'function') {{
          __raw.then(
            (__ok) => {{
              __checking = false;
              if (__done) return;
              if (__ok) return __finish({{ __osminiaiWait: true, status: 'ok' }});
              if (performance.now() >= __osminiai_deadline) {{
                return __finish({{ __osminiaiWait: true, status: 'timeout' }});
              }}
              __scheduleNext();
            }},
            (__e) => {{
              __checking = false;
              __finish(__osminiai_err(__e));
            }}
          );
          return;
        }}
        __checking = false;
        if (__raw) return __finish({{ __osminiaiWait: true, status: 'ok' }});
      }} catch (__e) {{
        __checking = false;
        return __finish(__osminiai_err(__e));
      }}
      if (performance.now() >= __osminiai_deadline) {{
        return __finish({{ __osminiaiWait: true, status: 'timeout' }});
      }}
      __scheduleNext();
    }};
    const __remaining = Math.max(1, Math.ceil(__osminiai_deadline - performance.now()));
    __timerId = setTimeout(() => {{
      if (__done) return;
      try {{
        const __raw = __osminiai_eval();
        if (__raw && typeof __raw.then === 'function') {{
          __raw.then(
            (__ok) => __finish(__ok ? {{ __osminiaiWait: true, status: 'ok' }} : {{ __osminiaiWait: true, status: 'timeout' }}),
            (__e) => __finish(__osminiai_err(__e))
          );
        }} else {{
          __finish(__raw ? {{ __osminiaiWait: true, status: 'ok' }} : {{ __osminiaiWait: true, status: 'timeout' }});
        }}
      }} catch (__e) {{
        __finish(__osminiai_err(__e));
      }}
    }}, __remaining);
    if ({use_mutation} && typeof MutationObserver === 'function' && typeof document !== 'undefined') {{
      __observer = new MutationObserver(() => __step());
      __observer.observe(document, {{
        childList: true,
        subtree: true,
        attributes: true,
        characterData: true
      }});
      if (__osminiai_initial_async) __step();
    }} else if (typeof requestAnimationFrame === 'function') {{
      __rafId = requestAnimationFrame(__step);
    }} else {{
      __pollTimerId = setTimeout(__step, 16);
    }}
  }});
}})()"#
    )
}

#[cfg_attr(not(test), allow(dead_code))]
async fn wait_for_expression(
    client: &mut CdpClient,
    expression: &str,
    timeout_ms: u64,
) -> Result<()> {
    wait_for_expression_with(client, expression, timeout_ms, WaitPolling::Raf).await
}

async fn wait_for_expression_with(
    client: &mut CdpClient,
    expression: &str,
    timeout_ms: u64,
    polling: WaitPolling,
) -> Result<()> {
    if let WaitPolling::Interval(fixed_ms) = polling {
        return wait_for_expression_interval(client, expression, timeout_ms, fixed_ms).await;
    }
    let effective_timeout = timeout_ms.max(1);
    let started = Instant::now();
    let deadline = started + Duration::from_millis(effective_timeout);
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(OsMiniError::Timeout(timeout_ms));
        }
        let remaining_ms = remaining.as_millis().max(1) as u64;
        let script = build_inpage_wait_script(expression, polling, remaining_ms);
        // Host-side safety net in case the renderer main thread is completely
        // wedged past timeout_ms and cannot fire the in-page timer.
        let host_budget = remaining + Duration::from_millis(250);
        let eval_outcome = tokio::time::timeout(
            host_budget,
            client.call(
                "Runtime.evaluate",
                json!({
                    "expression": script,
                    "returnByValue": true,
                    "awaitPromise": true
                }),
            ),
        )
        .await;
        match eval_outcome {
            Err(_) => return Err(OsMiniError::Timeout(timeout_ms)),
            Ok(Err(err)) => {
                let msg = err.to_string();
                if is_recoverable_wait_error(&msg) {
                    let left = deadline.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        return Err(OsMiniError::Timeout(timeout_ms));
                    }
                    sleep(Duration::from_millis(25).min(left)).await;
                    continue;
                }
                return Err(err);
            }
            Ok(Ok(result)) => {
                if let Some(exc) = result.get("exceptionDetails") {
                    let exc_str = exc.to_string();
                    if is_recoverable_wait_error(&exc_str) {
                        let left = deadline.saturating_duration_since(Instant::now());
                        if left.is_zero() {
                            return Err(OsMiniError::Timeout(timeout_ms));
                        }
                        sleep(Duration::from_millis(25).min(left)).await;
                        continue;
                    }
                    // If the user supplied a multi-statement script (e.g.
                    // `const x = ...; !!x`) that is valid as a top-level Script
                    // but not inside `() => (...)`, fall back to host interval
                    // polling (which will also surface genuine SyntaxErrors).
                    if exc_str.contains("SyntaxError") {
                        let left_ms = deadline
                            .saturating_duration_since(Instant::now())
                            .as_millis()
                            .max(1) as u64;
                        return wait_for_expression_interval(client, expression, left_ms, None)
                            .await;
                    }
                    return Err(OsMiniError::Other(format!("JavaScript error: {exc}")));
                }
                let value = result
                    .get("result")
                    .and_then(|r| r.get("value"))
                    .cloned()
                    .unwrap_or(Value::Null);
                if value.get("__osminiaiWait").and_then(|v| v.as_bool()) == Some(true) {
                    match value.get("status").and_then(|v| v.as_str()) {
                        Some("ok") => return Ok(()),
                        Some("timeout") => return Err(OsMiniError::Timeout(timeout_ms)),
                        Some("error") => {
                            let msg = value
                                .get("message")
                                .and_then(|v| v.as_str())
                                .unwrap_or("wait_for expression threw");
                            return Err(OsMiniError::Other(format!("JavaScript error: {msg}")));
                        }
                        _ => return Err(OsMiniError::Timeout(timeout_ms)),
                    }
                }
                // Non-JS stub/mock CDP server: fall back cleanly to host-side
                // interval polling so raw expression matching still works.
                let left_ms = deadline
                    .saturating_duration_since(Instant::now())
                    .as_millis()
                    .max(1) as u64;
                return wait_for_expression_interval(client, expression, left_ms, None).await;
            }
        }
    }
}

async fn wait_for_expression_interval(
    client: &mut CdpClient,
    expression: &str,
    timeout_ms: u64,
    fixed_interval_ms: Option<u64>,
) -> Result<()> {
    let started = Instant::now();
    let deadline = started + Duration::from_millis(timeout_ms.max(1));
    loop {
        match client.evaluate(expression).await {
            Ok(found) => {
                if json_truthy(&found) {
                    return Ok(());
                }
            }
            Err(err) => {
                if !is_recoverable_wait_error(&err.to_string()) {
                    return Err(err);
                }
            }
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(OsMiniError::Timeout(timeout_ms));
        }
        let poll_ms = if let Some(ms) = fixed_interval_ms {
            ms.max(1)
        } else {
            let elapsed_ms = started.elapsed().as_millis();
            if elapsed_ms < 200 {
                20
            } else if elapsed_ms < 1_000 {
                50
            } else {
                100
            }
        };
        sleep(Duration::from_millis(poll_ms).min(remaining)).await;
    }
}

pub fn json_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(v) => *v,
        Value::Number(n) => n.as_f64().map(|v| v != 0.0).unwrap_or(true),
        Value::String(s) => !s.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

pub fn launch_opts_from_args(args: &Value) -> Result<BrowserLaunchOpts> {
    BrowserLaunchOpts::from_args(args)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_and_validates_steps() {
        let steps = parse_steps(&json!({
            "steps": [
                {"action":"navigate","url":"https://example.com","wait_until":"load"},
                {"action":"wait_ms","ms":10},
                {"action":"wait_for_selector","selector":"#app"},
                {"action":"wait_for","expression":"window.ready === true","timeout_ms":250},
                {"action":"click","selector":"button"},
                {"action":"page_map"},
                {"action":"click_ref","ref":1},
                {"action":"type_ref","type_ref":{"ref":2,"text":"hello"}},
                {"action":"type","selector":"input","text":"hi"},
                {"action":"eval_js","expression":"1+1"},
                {"action":"evaluate_on_new_document","expression":"window.__flag=1"},
                {"action":"set_viewport","width":800,"height":600},
                {"action":"screenshot","output":"shot.png"},
                {"action":"screenshot","output":"shot-2.png"},
                {"action":"wait_stable","timeout_ms":250},
                {"action":"wait","ms":5},
                {"action":"dump_dom","output":"dom.html"}
            ]
        }))
        .unwrap();
        assert_eq!(steps.len(), 17);
        assert_eq!(steps.iter().filter(|s| s.action == "screenshot").count(), 2);
        assert!(steps.iter().any(|s| s.action == "wait_stable"));
        assert!(parse_steps(&json!({"steps":[{"action":"click_ref"}]})).is_err());
        assert!(parse_steps(&json!({"steps":[{"action":"type_ref","ref":2}]})).is_err());
        assert!(parse_steps(&json!({"steps":[{"action":"explode"}]})).is_err());
        assert!(parse_steps(&json!({"steps":[{"action":"click"}]})).is_err());
        assert!(parse_steps(&json!({"steps":[{"action":"wait_for"}]})).is_err());
        assert!(parse_steps(&json!({"steps":[{"action":"set_viewport","width":800}]})).is_err());
    }

    #[test]
    fn interact_options_default_wait_until_load_and_wait_ms_zero() {
        let opts = InteractOptions::from_args(&json!({}), 10_000).unwrap();
        assert_eq!(opts.wait_until, WaitUntil::Load);
        assert_eq!(opts.wait_ms, 0);
        assert_eq!(opts.viewport.width, 1280);
        assert_eq!(opts.viewport.height, 720);
        let custom = InteractOptions::from_args(
            &json!({
                "wait_until": "domcontentloaded",
                "wait_ms": 25,
                "width": 800,
                "height": 600,
                "device_scale_factor": 2,
                "init_script": "window.__x=1"
            }),
            10_000,
        )
        .unwrap();
        assert_eq!(custom.wait_until, WaitUntil::DomContentLoaded);
        assert_eq!(custom.wait_ms, 25);
        assert_eq!(custom.viewport.width, 800);
        assert_eq!(custom.init_scripts, vec!["window.__x=1".to_string()]);
        let fast = InteractOptions::from_args(&json!({"ai_fast": true}), 10_000).unwrap();
        assert!(fast.launch.ai_fast);
        assert!(fast
            .init_scripts
            .iter()
            .any(|s| s.contains("animation-duration: 0.001ms")));
        assert!(fast.launch.block_urls.iter().any(|u| u.contains(".woff")));
    }

    #[test]
    fn wait_stable_and_multi_shot_steps_parse() {
        let steps = parse_steps(&json!({
            "steps": [
                {"action":"navigate","url":"https://example.com","wait_stable": true},
                {"action":"wait_stable","timeout_ms": 400},
                {"action":"screenshot","output":"angle-a.png"},
                {"action":"click","selector":"#next"},
                {"action":"screenshot","output":"angle-b.png"}
            ]
        }))
        .unwrap();
        assert_eq!(steps.len(), 5);
        assert_eq!(steps[1].action, "wait_stable");
        assert_eq!(
            steps
                .iter()
                .filter(|s| s.action == "screenshot")
                .map(|s| s.output.clone().unwrap())
                .collect::<Vec<_>>(),
            vec!["angle-a.png".to_string(), "angle-b.png".to_string()]
        );
        assert!(parse_steps(&json!({"steps":[{"action":"wait"}]})).is_err());
    }

    #[test]
    fn identical_stub_frames_count_as_stable() {
        assert!(frames_are_stable(b"png-bytes", b"png-bytes"));
        assert!(!frame_looks_blank(b"png-bytes"));
        assert!(frame_looks_blank(b""));
    }

    #[test]
    fn wait_stable_hash_script_and_fallback_logic() {
        let script = wait_stable_hash_script();
        assert!(script.contains("osminiai-wait-stable"));
        assert!(script.contains("canvas-hash"));
        assert!(script.contains("dom-hash"));
        assert!(script.contains("64"));
        assert!(script.contains("48"));
        assert!(script.contains("drawImage"));
        let canvas = parse_frame_hash(&json!({
            "method": "canvas-hash",
            "hash": "abc",
            "mean": 12.0,
            "blank": false
        }))
        .unwrap();
        let same = parse_frame_hash(&json!({
            "method": "canvas-hash",
            "hash": "abc",
            "mean": 12.2,
            "blank": false
        }))
        .unwrap();
        assert!(hashes_are_stable(&canvas, &same));
        let blank = parse_frame_hash(&json!({
            "method": "dom-hash",
            "hash": "zzz",
            "mean": 0.0,
            "blank": true
        }))
        .unwrap();
        assert!(!hashes_are_stable(&canvas, &blank));
        assert_eq!(
            choose_wait_stable_fallback(Some(&canvas), false),
            "canvas-hash"
        );
        assert_eq!(choose_wait_stable_fallback(None, true), "cdp-jpeg");
        assert!(parse_frame_hash(&json!("(() => {})()")).is_none());
    }

    #[tokio::test]
    async fn host_wait_sleeps_on_the_runtime_clock() {
        let started = Instant::now();
        host_sleep_ms(40).await;
        let elapsed = started.elapsed().as_millis();
        assert!(elapsed >= 40, "host wait returned too quickly: {elapsed}ms");
        assert!(
            elapsed < 400,
            "host wait stretched far beyond 40ms: {elapsed}ms"
        );
    }

    #[test]
    fn parses_devtools_listening_and_active_port() {
        let ready = parse_devtools_listening(
            "noise\nDevTools listening on ws://127.0.0.1:9333/devtools/browser/abc\n",
        )
        .unwrap();
        assert_eq!(ready.port, 9333);
        assert_eq!(
            ready.browser_ws.as_deref(),
            Some("ws://127.0.0.1:9333/devtools/browser/abc")
        );
        assert!(parse_devtools_listening("DevTools listening on ws://example.com:1/x").is_none());

        let file = parse_devtools_active_port("9444\n/devtools/browser/stub\n").unwrap();
        assert_eq!(file.port, 9444);
        assert_eq!(
            file.browser_ws.as_deref(),
            Some("ws://127.0.0.1:9444/devtools/browser/stub")
        );
        assert_eq!(DEBUG_PORT_POLL_MS, 4);
        assert_eq!(
            page_websocket_url(9444, "page-1"),
            "ws://127.0.0.1:9444/devtools/page/page-1"
        );
        assert_eq!(
            target_id_from_page_ws("ws://127.0.0.1:9444/devtools/page/page-1").as_deref(),
            Some("page-1")
        );
    }

    #[test]
    fn json_truthy_matches_javascript_basics() {
        assert!(!json_truthy(&json!(null)));
        assert!(!json_truthy(&json!(false)));
        assert!(!json_truthy(&json!(0)));
        assert!(!json_truthy(&json!("")));
        assert!(json_truthy(&json!(true)));
        assert!(json_truthy(&json!(2)));
        assert!(json_truthy(&json!("ok")));
    }

    #[tokio::test]
    async fn cdp_client_round_trip_against_mock() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            while let Some(Ok(msg)) = ws.next().await {
                if let Message::Text(text) = msg {
                    let req: Value = serde_json::from_str(&text).unwrap();
                    let id = req.get("id").cloned().unwrap_or(json!(1));
                    let method = req.get("method").and_then(|v| v.as_str()).unwrap_or("");
                    let result = if method == "Runtime.evaluate" {
                        json!({"result": {"type":"number","value": 2}})
                    } else {
                        json!({})
                    };
                    let reply = json!({"id": id, "result": result});
                    ws.send(Message::Text(reply.to_string().into()))
                        .await
                        .unwrap();
                }
            }
        });
        let mut client = CdpClient::connect(&format!("ws://{addr}")).await.unwrap();
        client.call("Page.enable", json!({})).await.unwrap();
        let value = client.evaluate("1+1").await.unwrap();
        assert_eq!(value, json!(2));
    }

    #[tokio::test]
    async fn wait_for_times_out_when_expression_stays_false() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            while let Some(Ok(msg)) = ws.next().await {
                if let Message::Text(text) = msg {
                    let req: Value = serde_json::from_str(&text).unwrap();
                    let id = req.get("id").cloned().unwrap_or(json!(1));
                    let reply =
                        json!({"id": id, "result": {"result": {"type":"boolean","value": false}}});
                    ws.send(Message::Text(reply.to_string().into()))
                        .await
                        .unwrap();
                }
            }
        });
        let mut client = CdpClient::connect(&format!("ws://{addr}")).await.unwrap();
        let err = wait_for_expression(&mut client, "false", 120)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("timeout"));
    }

    #[test]
    fn wait_polling_parses_modes_and_validates_steps() {
        assert_eq!(WaitPolling::parse(None, None).unwrap(), WaitPolling::Raf);
        assert_eq!(
            WaitPolling::parse(Some(&json!("raf")), None).unwrap(),
            WaitPolling::Raf
        );
        assert_eq!(
            WaitPolling::parse(Some(&json!("mutation")), None).unwrap(),
            WaitPolling::Mutation
        );
        assert_eq!(
            WaitPolling::parse(Some(&json!("interval")), None).unwrap(),
            WaitPolling::Interval(None)
        );
        assert_eq!(
            WaitPolling::parse(Some(&json!("interval")), Some(25)).unwrap(),
            WaitPolling::Interval(Some(25))
        );
        assert_eq!(
            WaitPolling::parse(None, Some(50)).unwrap(),
            WaitPolling::Interval(Some(50))
        );
        assert_eq!(
            WaitPolling::parse(Some(&json!(75)), None).unwrap(),
            WaitPolling::Interval(Some(75))
        );
        assert!(WaitPolling::parse(Some(&json!("bogus")), None).is_err());
        assert!(WaitPolling::parse(Some(&json!(0)), None).is_err());

        let script_raf = build_inpage_wait_script("window.ready === true;", WaitPolling::Raf, 5000);
        assert!(script_raf.contains("requestAnimationFrame"));
        assert!(script_raf.contains("window.ready === true"));
        assert!(!script_raf.contains("window.ready === true;"));
        assert!(!script_raf.contains("new Function"));

        let script_mut =
            build_inpage_wait_script("!!document.querySelector('#ok')", WaitPolling::Mutation, 5000);
        assert!(script_mut.contains("MutationObserver"));

        assert!(parse_steps(&json!({"steps":[
            {"action":"wait_for","expression":"window.ok","polling":"raf"},
            {"action":"wait_for","expression":"window.ok","polling":"mutation"},
            {"action":"wait_for","expression":"window.ok","polling":"interval","interval_ms":25},
            {"action":"wait_for_selector","selector":"#ok","polling":"mutation"}
        ]}))
        .is_ok());
        assert!(parse_steps(&json!({"steps":[
            {"action":"wait_for","expression":"window.ok","polling":"unknown"}
        ]}))
        .is_err());
        assert!(parse_steps(&json!({"steps":[
            {"action":"wait_for_selector","selector":"#ok","polling":0}
        ]}))
        .is_err());
    }

    #[tokio::test]
    async fn wait_for_inpage_handles_ok_error_and_navigation_retry() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            let mut nav_calls = 0u32;
            while let Some(Ok(msg)) = ws.next().await {
                if let Message::Text(text) = msg {
                    let req: Value = serde_json::from_str(&text).unwrap();
                    let id = req.get("id").cloned().unwrap_or(json!(1));
                    let expr = req
                        .get("params")
                        .and_then(|p| p.get("expression"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    let reply = if expr.contains("THROW_ME") {
                        json!({"id": id, "result": {"result": {"type":"object","value": {
                            "__osminiaiWait": true,
                            "status": "error",
                            "message": "ReferenceError: THROW_ME is not defined"
                        }}}})
                    } else if expr.contains("NAV_RETRY") {
                        nav_calls += 1;
                        if nav_calls == 1 {
                            json!({"id": id, "error": {"code": -32000, "message": "Execution context was destroyed."}})
                        } else {
                            json!({"id": id, "result": {"result": {"type":"object","value": {
                                "__osminiaiWait": true,
                                "status": "ok"
                            }}}})
                        }
                    } else if expr.contains("RAW_INTERVAL") {
                        // Must receive the raw expression without in-page wrapper
                        assert!(!expr.contains("__osminiaiWait"));
                        json!({"id": id, "result": {"result": {"type":"boolean","value": true}}})
                    } else {
                        json!({"id": id, "result": {"result": {"type":"object","value": {
                            "__osminiaiWait": true,
                            "status": "timeout"
                        }}}})
                    };
                    ws.send(Message::Text(reply.to_string().into()))
                        .await
                        .unwrap();
                }
            }
        });
        let mut client = CdpClient::connect(&format!("ws://{addr}")).await.unwrap();

        let err = wait_for_expression_with(&mut client, "THROW_ME", 2000, WaitPolling::Raf)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("ReferenceError: THROW_ME"), "{err}");

        wait_for_expression_with(&mut client, "NAV_RETRY", 2000, WaitPolling::Raf)
            .await
            .unwrap();

        wait_for_expression_with(
            &mut client,
            "RAW_INTERVAL",
            2000,
            WaitPolling::Interval(Some(10)),
        )
        .await
        .unwrap();

        let timeout = wait_for_expression_with(&mut client, "NEVER", 150, WaitPolling::Raf)
            .await
            .unwrap_err();
        assert!(timeout.to_string().contains("timeout"), "{timeout}");
    }

    #[tokio::test]
    async fn cdp_client_flattened_session_attaches_and_tags_commands() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            while let Some(Ok(msg)) = ws.next().await {
                if let Message::Text(text) = msg {
                    let req: Value = serde_json::from_str(&text).unwrap();
                    let id = req.get("id").cloned().unwrap_or(json!(1));
                    let method = req.get("method").and_then(|v| v.as_str()).unwrap_or("");
                    let reply = if method == "Target.attachToTarget" {
                        json!({"id": id, "result": {"sessionId": "sess-42"}})
                    } else {
                        assert_eq!(
                            req.get("sessionId").and_then(|v| v.as_str()),
                            Some("sess-42")
                        );
                        json!({"id": id, "sessionId": "sess-42", "result": {"result": {"type":"number","value": 7}}})
                    };
                    ws.send(Message::Text(reply.to_string().into()))
                        .await
                        .unwrap();
                }
            }
        });
        let mut client = CdpClient::connect(&format!("ws://{addr}")).await.unwrap();
        assert!(client.attach_page_target("target-1").await.unwrap());
        let val = client.evaluate("3+4").await.unwrap();
        assert_eq!(val, json!(7));
    }

    #[test]
    fn blank_reset_helpers_handle_blank_urls_and_step_order() {
        assert!(is_blank_url(""));
        assert!(is_blank_url("about:blank"));
        assert!(is_blank_url(BLANK_RESET_URL));
        assert!(!is_blank_url("http://127.0.0.1:8765/index.html"));

        let dir = tempfile::tempdir().unwrap();
        let vfs = Vfs::open(dir.path()).unwrap();
        let resolve = |p: &str| Ok(dir.path().join(p));
        let ctx = InteractContext {
            home: dir.path(), max_output_bytes: 1024,
            vfs: &vfs,
            resolve_html: &resolve,
            write_host: None,
            url_overrides: &[],
        };

        let nav_first = parse_steps(&json!({
            "steps": [
                {"action": "set_viewport", "width": 640, "height": 480},
                {"action": "init_script", "expression": "window.__x = 1"},
                {"action": "navigate", "url": "http://127.0.0.1:8765/index.html"},
                {"action": "screenshot", "output": "shot.png"}
            ]
        }))
        .unwrap();
        assert_eq!(
            first_navigation_before_dom_access(&ctx, &nav_first)
                .unwrap()
                .as_deref(),
            Some("http://127.0.0.1:8765/index.html")
        );

        let eval_first = parse_steps(&json!({
            "steps": [
                {"action": "eval_js", "expression": "location.href"},
                {"action": "navigate", "url": "http://127.0.0.1:8765/index.html"}
            ]
        }))
        .unwrap();
        assert!(first_navigation_before_dom_access(&ctx, &eval_first)
            .unwrap()
            .is_none());
    }
}

#[test]
fn navigation_timeout_honors_caller_timeout_above_30s() {
    // Caller passes timeout_ms larger than the 30 s navigation default: no cap.
    let opts = InteractOptions::from_args(&json!({"timeout_ms": 90_000}), 90_000).unwrap();
    assert!(opts.explicit_timeout);
    assert_eq!(opts.timeout_ms, 90_000);
    assert_eq!(opts.nav_timeout_ms(), 90_000);
    assert!(opts.nav_timeout_ms() > DEFAULT_NAV_TIMEOUT_MS);

    // Caller passes a smaller timeout: honored as given.
    let small = InteractOptions::from_args(&json!({"timeout_ms": 5_000}), 5_000).unwrap();
    assert_eq!(small.nav_timeout_ms(), 5_000);

    // No timeout_ms: keep the existing defaults (30 s call, 30 s navigation),
    // even if adapters.json raised the browser timeout.
    let default = InteractOptions::from_args(&json!({}), 30_000).unwrap();
    assert!(!default.explicit_timeout);
    assert_eq!(default.timeout_ms, 30_000);
    assert_eq!(default.nav_timeout_ms(), DEFAULT_NAV_TIMEOUT_MS);
    let file_cfg = InteractOptions::from_args(&json!({}), 120_000).unwrap();
    assert_eq!(file_cfg.nav_timeout_ms(), DEFAULT_NAV_TIMEOUT_MS);

    // max_ms larger than 30 s without timeout_ms: no hidden 30 s cap fires first.
    let capped = InteractOptions::from_args(&json!({"max_ms": 60_000}), 30_000).unwrap();
    assert_eq!(capped.timeout_ms, 60_000 + MAX_MS_TIMEOUT_GRACE_MS);
    assert!(capped.nav_timeout_ms() > 60_000);

    // Explicit timeout_ms always wins, even below max_ms.
    let both = InteractOptions::from_args(&json!({"timeout_ms": 40_000, "max_ms": 60_000}), 40_000)
        .unwrap();
    assert_eq!(both.timeout_ms, 40_000);
    assert_eq!(both.nav_timeout_ms(), 40_000);
    assert_eq!(effective_timeout_ms(30_000, false, Some(10)), 30_000);
    assert_eq!(effective_timeout_ms(0, true, None), 1);
}

#[test]
fn steps_accept_output_host_and_options_parse_overrides() {
    let steps = parse_steps(&json!({"steps":[
        {"action":"screenshot","output_host":"/tmp/a.png"},
        {"action":"dump_dom","output":"d.html","output_host":"d.html"},
        {"action":"save_storage","output_host":"state.json"}
    ]}))
    .unwrap();
    assert_eq!(steps[0].output_host.as_deref(), Some("/tmp/a.png"));
    assert!(steps[0].output.is_none());
    assert_eq!(steps[2].output_host.as_deref(), Some("state.json"));
    assert!(parse_steps(&json!({"steps":[{"action":"save_storage"}]})).is_err());
    let opts = InteractOptions::from_args(
        &json!({"override_urls":[{"pattern":"*://example.com/app.js","path":"local/app.js"}]}),
        30_000,
    )
    .unwrap();
    assert_eq!(opts.url_overrides[0].path, "local/app.js");
    assert!(InteractOptions::from_args(&json!({"route": 5}), 30_000).is_err());
}

#[test]
fn step_output_writes_vfs_and_host_and_reports_host_path() {
    let dir = tempfile::tempdir().unwrap();
    let vfs = Vfs::open(dir.path()).unwrap();
    let host_dir = tempfile::tempdir().unwrap();
    let roots = crate::adapters::host_output::HostRoots::new([host_dir.path().to_path_buf()], None);
    let write = |raw: &str, bytes: &[u8]| -> Result<String> {
        Ok(roots.write(raw, bytes, None)?.display().to_string())
    };
    let resolve = |p: &str| Ok(dir.path().join(p));
    let ctx = InteractContext {
        home: dir.path(),
        max_output_bytes: 1024,
        vfs: &vfs,
        resolve_html: &resolve,
        write_host: Some(&write),
        url_overrides: &[],
    };
    let step = |v: Value| -> BrowserStep { serde_json::from_value(v).unwrap() };
    let inside = host_dir.path().join("out/shot.png");
    let (vfs_out, host) = ctx
        .write_step_output(
            &step(json!({"action":"screenshot","output":"shot.png","output_host":inside})),
            Some("screenshot.png"),
            b"png",
        )
        .unwrap();
    assert_eq!(vfs_out.as_deref(), Some("shot.png"));
    assert_eq!(vfs.read("shot.png").unwrap(), b"png");
    assert_eq!(std::fs::read(host.unwrap()).unwrap(), b"png");
    // output_host alone does not also drop a default screenshot.png into the VFS.
    let (vfs_out, host) = ctx
        .write_step_output(
            &step(json!({"action":"screenshot","output_host":inside})),
            Some("screenshot.png"),
            b"png2",
        )
        .unwrap();
    assert!(vfs_out.is_none() && host.is_some());
    assert!(vfs.read("screenshot.png").is_err());
    // Outside the allowed folders: rejected, nothing written.
    let other = tempfile::tempdir().unwrap();
    let outside = other.path().join("x.png");
    assert!(ctx
        .write_step_output(
            &step(json!({"action":"screenshot","output_host":outside})),
            None,
            b"x",
        )
        .is_err());
    assert!(!outside.exists());
}

#[test]
fn qa_options_and_steps() {
    let opts = InteractOptions::from_args(
        &json!({"network_log":"all","console_log":true,"max_ms":50}),
        100,
    )
    .unwrap();
    assert!(opts.network_all && opts.network_log && opts.console_log && opts.max_ms == Some(50));
    let off = InteractOptions::from_args(&json!({}), 100).unwrap();
    assert_eq!(capture::Capture::default().take(&off), json!({}));
    assert!(off.max_ms.is_none());
    parse_steps(&json!({"steps":[{"action":"save_storage","output":"s"},{"action":"restore_storage","path":"s"},{"action":"sample","count":500,"expression":"1"}]})).unwrap();
    for invalid in [
        json!({"count":501}),
        json!({"interval_ms":10,"duration_ms":5001}),
        json!({"count":1,"interval_ms":9}),
        json!({}),
    ] {
        let mut step = invalid;
        step["action"] = json!("sample");
        step["expression"] = json!("1");
        assert!(parse_steps(&json!({"steps":[step]})).is_err());
    }
}
