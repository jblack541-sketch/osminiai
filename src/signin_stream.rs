//! Owner-only streamed sign-in view backed by the bundled OSminiBrowser (`headless_shell`).
//!
//! Launches the exact same headless Chromium binary used by later browser jobs directly
//! on the session's kept login profile (`browser-login-<digest>/data`), streams frames
//! via CDP `Page.startScreencast`, forwards owner mouse/keyboard/paste/navigation input,
//! tracks popups and real URLs, auto-closes after 5 minutes of inactivity, and shuts down
//! cleanly via CDP `Browser.close` so `Network/Cookies` flushes to disk before releasing
//! the `ProfileLease`.
//!
//! Security: keystrokes, pasted text, cookies, and screencast frames are kept strictly
//! in memory and are never logged.

use crate::adapters::browser::{interactive_args_for, BrowserLaunchOpts, Viewport};
use crate::adapters::cdp;
use crate::adapters::discover::load_adapter_config;
use crate::adapters::profile::{self, ProfileLease};
use crate::adapters::stage::StageDir;
use crate::error::{OsMiniError, Result};
use futures_util::{SinkExt, StreamExt};
use parking_lot::Mutex as SyncMutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashSet, VecDeque};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::process::Child;
use tokio::sync::{mpsc, oneshot, Mutex as AsyncMutex};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{connect_async_with_config, MaybeTlsStream, WebSocketStream};

type WsStream = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;

pub const VIEWPORT_WIDTH: u32 = 1280;
pub const VIEWPORT_HEIGHT: u32 = 800;
pub const DEFAULT_IDLE_TIMEOUT: Duration = Duration::from_secs(300);
const BROWSER_READY_TIMEOUT_MS: u64 = 20_000;
const CDP_CALL_TIMEOUT: Duration = Duration::from_secs(5);
const BROWSER_CLOSE_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_INPUT_TEXT_BYTES: usize = 64 * 1024;
const IDLE_CHECK_INTERVAL: Duration = Duration::from_secs(5);
const SEED_FRAME_DELAY: Duration = Duration::from_millis(350);

#[derive(Debug, Deserialize)]
pub struct StartRequest {
    pub session: String,
    pub url: String,
}

#[derive(Debug, Serialize)]
pub struct StartResponse {
    pub ok: bool,
    pub session_id: String,
    pub session: String,
    pub url: String,
}

#[derive(Debug, Deserialize)]
pub struct FrameQuery {
    pub session_id: String,
}

#[derive(Debug, Serialize)]
pub struct FrameResponse {
    pub active: bool,
    pub url: String,
    pub frame_b64: Option<String>,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
pub enum ModifiersInput {
    Mask(u32),
    Names(Vec<String>),
}

#[derive(Debug, Deserialize)]
pub struct InputRequest {
    pub session_id: String,
    pub kind: String,
    #[serde(default)]
    pub x: Option<f64>,
    #[serde(default)]
    pub y: Option<f64>,
    #[serde(default)]
    pub button: Option<String>,
    #[serde(default)]
    pub buttons: Option<u32>,
    #[serde(default)]
    pub click_count: Option<u32>,
    #[serde(default)]
    pub delta_x: Option<f64>,
    #[serde(default)]
    pub delta_y: Option<f64>,
    #[serde(default)]
    pub key: Option<String>,
    #[serde(default)]
    pub code: Option<String>,
    #[serde(default)]
    pub modifiers: Option<ModifiersInput>,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct CloseRequest {
    #[serde(default)]
    pub session_id: Option<String>,
}

#[derive(Debug)]
enum ValidatedInput {
    MouseEvents(Vec<Value>),
    KeyEvents { down: Value, up: Value },
    InsertText(String),
    Navigate(String),
    Back,
    Reload,
}

enum SessionCommand {
    Input {
        action: ValidatedInput,
        reply: oneshot::Sender<Result<String>>,
    },
    Close,
}

struct SharedState {
    active: bool,
    url: String,
    frame_b64: Option<String>,
    width: u32,
    height: u32,
    last_activity: Instant,
}

struct ActiveSession {
    session_id: String,
    profile_session: String,
    cmd_tx: mpsc::Sender<SessionCommand>,
    shared: Arc<SyncMutex<SharedState>>,
    task: tokio::task::JoinHandle<()>,
}

#[derive(Clone)]
pub struct SignInManager {
    inner: Arc<AsyncMutex<Option<ActiveSession>>>,
    idle_timeout: Duration,
}

impl Default for SignInManager {
    fn default() -> Self {
        Self::new()
    }
}

impl SignInManager {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(AsyncMutex::new(None)),
            idle_timeout: DEFAULT_IDLE_TIMEOUT,
        }
    }

    pub async fn start(
        &self,
        home: &Path,
        profile_session: &str,
        raw_url: &str,
    ) -> Result<StartResponse> {
        let profile_session = profile_session.trim();
        if profile_session.is_empty() {
            return Err(OsMiniError::Invalid("missing session".into()));
        }
        let url = validate_http_url(raw_url)?;
        let policy = crate::host::load(home)?;
        if !policy.keep_login.contains(profile_session) {
            return Err(OsMiniError::Invalid(
                "Keep logins is off for this session. Turn it on first with Keep logins.".into(),
            ));
        }
        let cfg = load_adapter_config(home);
        let binary = crate::adapters::discover_browser(&cfg).ok_or_else(|| {
            OsMiniError::NotFound(
                "No bundled OSminiBrowser or Chromium browser was found on this computer.".into(),
            )
        })?;

        let mut guard = self.inner.lock().await;
        if let Some(prev) = guard.take() {
            stop_active_session(prev).await;
        }

        let lease = profile::login_profile(home, profile_session)?;
        let profile_dir = lease.dir.clone();
        let stage = StageDir::create_short()?;
        let launch = BrowserLaunchOpts::default();
        let viewport = Viewport::new(VIEWPORT_WIDTH, VIEWPORT_HEIGHT, 1.0)?;
        let args = interactive_args_for(
            &profile_dir,
            &launch,
            viewport,
            profile::is_headless_shell_binary(&binary),
        );
        let vk_icd = crate::adapters::vrooom::browser_vk_icd_manifest(&launch);
        let mut child = match crate::adapters::spawn_browser_daemon(
            &binary,
            &args,
            &stage.path,
            vk_icd.as_deref(),
        ) {
            Ok(child) => child,
            Err(err) => {
                drop(stage);
                drop(lease);
                return Err(err);
            }
        };

        let ready = match crate::adapters::wait_for_browser_ready(
            &mut child,
            &profile_dir,
            BROWSER_READY_TIMEOUT_MS,
        )
        .await
        {
            Ok(ready) => ready,
            Err(err) => {
                abort_startup_child(&mut child).await;
                drop(stage);
                drop(lease);
                return Err(err);
            }
        };

        let browser_ws = match ready.browser_ws {
            Some(ws) => ws,
            None => match cdp::discover_browser_ws(ready.port).await {
                Ok(ws) => ws,
                Err(err) => {
                    abort_startup_child(&mut child).await;
                    drop(stage);
                    drop(lease);
                    return Err(err);
                }
            },
        };

        let shared = Arc::new(SyncMutex::new(SharedState {
            active: true,
            url: url.clone(),
            frame_b64: None,
            width: VIEWPORT_WIDTH,
            height: VIEWPORT_HEIGHT,
            last_activity: Instant::now(),
        }));

        let mut cdp_loop = match CdpSessionLoop::connect(&browser_ws, shared.clone()).await {
            Ok(conn) => conn,
            Err(err) => {
                abort_startup_child(&mut child).await;
                drop(stage);
                drop(lease);
                return Err(err);
            }
        };

        if let Err(err) = cdp_loop.initialize(&url).await {
            cdp_loop.close_browser().await;
            abort_startup_child(&mut child).await;
            drop(stage);
            drop(lease);
            return Err(err);
        }

        let current_url = shared.lock().url.clone();
        let session_id = uuid::Uuid::new_v4().to_string();
        let (cmd_tx, cmd_rx) = mpsc::channel(64);
        let idle_timeout = self.idle_timeout;
        let task_shared = shared.clone();
        let task = tokio::spawn(async move {
            cdp_loop
                .run(cmd_rx, child, stage, lease, task_shared, idle_timeout)
                .await;
        });

        *guard = Some(ActiveSession {
            session_id: session_id.clone(),
            profile_session: profile_session.to_string(),
            cmd_tx,
            shared,
            task,
        });

        Ok(StartResponse {
            ok: true,
            session_id,
            session: profile_session.to_string(),
            url: current_url,
        })
    }

    pub async fn frame(&self, session_id: &str) -> FrameResponse {
        let guard = self.inner.lock().await;
        let Some(active) = guard.as_ref() else {
            return inactive_frame();
        };
        if active.session_id != session_id {
            return inactive_frame();
        }
        let mut s = active.shared.lock();
        if !s.active {
            return inactive_frame();
        }
        s.last_activity = Instant::now();
        FrameResponse {
            active: true,
            url: s.url.clone(),
            frame_b64: s.frame_b64.clone(),
            width: s.width,
            height: s.height,
        }
    }

    pub async fn input(&self, req: InputRequest) -> Result<String> {
        let action = validate_input(&req)?;
        let (cmd_tx, shared) = {
            let guard = self.inner.lock().await;
            let Some(active) = guard.as_ref() else {
                return Err(OsMiniError::NotFound("sign-in session is not active".into()));
            };
            if active.session_id != req.session_id || !active.shared.lock().active {
                return Err(OsMiniError::NotFound("sign-in session is not active".into()));
            }
            (active.cmd_tx.clone(), active.shared.clone())
        };
        shared.lock().last_activity = Instant::now();
        let (reply_tx, reply_rx) = oneshot::channel();
        cmd_tx
            .send(SessionCommand::Input {
                action,
                reply: reply_tx,
            })
            .await
            .map_err(|_| OsMiniError::NotFound("sign-in session is not active".into()))?;
        tokio::time::timeout(Duration::from_secs(10), reply_rx)
            .await
            .map_err(|_| OsMiniError::Timeout(10_000))?
            .map_err(|_| OsMiniError::NotFound("sign-in session closed".into()))?
    }

    pub async fn close(&self, session_id: Option<&str>) -> bool {
        let taken = {
            let mut guard = self.inner.lock().await;
            let matches = match (guard.as_ref(), session_id) {
                (Some(_), None) => true,
                (Some(active), Some(id)) => active.session_id == id,
                (None, _) => false,
            };
            if matches {
                guard.take()
            } else {
                None
            }
        };
        if let Some(active) = taken {
            stop_active_session(active).await;
            true
        } else {
            false
        }
    }

    pub async fn close_for_profile_session(&self, profile_session: &str) {
        let taken = {
            let mut guard = self.inner.lock().await;
            if guard
                .as_ref()
                .is_some_and(|a| a.profile_session == profile_session)
            {
                guard.take()
            } else {
                None
            }
        };
        if let Some(active) = taken {
            stop_active_session(active).await;
        }
    }

    pub async fn close_all(&self) {
        let taken = {
            let mut guard = self.inner.lock().await;
            guard.take()
        };
        if let Some(active) = taken {
            stop_active_session(active).await;
        }
    }
}

async fn stop_active_session(active: ActiveSession) {
    let _ = active.cmd_tx.send(SessionCommand::Close).await;
    let _ = active.task.await;
}

async fn abort_startup_child(child: &mut Child) {
    if child.try_wait().ok().flatten().is_none() {
        crate::adapters::kill_process_tree(child).await;
    }
    let _ = child.wait().await;
}

fn inactive_frame() -> FrameResponse {
    FrameResponse {
        active: false,
        url: String::new(),
        frame_b64: None,
        width: 0,
        height: 0,
    }
}

pub fn validate_http_url(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    let parsed = reqwest::Url::parse(trimmed)
        .map_err(|_| OsMiniError::Invalid("Use a valid http or https address.".into()))?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return Err(OsMiniError::Invalid(
            "Use an http or https address.".into(),
        ));
    }
    Ok(parsed.to_string())
}

fn parse_modifiers(input: Option<&ModifiersInput>) -> Result<u32> {
    match input {
        None => Ok(0),
        Some(ModifiersInput::Mask(mask)) => Ok(*mask & 0x0F),
        Some(ModifiersInput::Names(names)) => {
            let mut mask = 0u32;
            for name in names {
                mask |= match name.to_ascii_lowercase().as_str() {
                    "alt" => 1,
                    "ctrl" | "control" => 2,
                    "meta" | "cmd" => 4,
                    "shift" => 8,
                    _ => return Err(OsMiniError::Invalid("unknown key modifier".into())),
                };
            }
            Ok(mask)
        }
    }
}

fn validate_coord(val: Option<f64>, default: Option<f64>, label: &str) -> Result<f64> {
    let v = match (val, default) {
        (Some(v), _) => v,
        (None, Some(d)) => d,
        (None, None) => return Err(OsMiniError::Invalid(format!("missing {label}"))),
    };
    if !v.is_finite() {
        return Err(OsMiniError::Invalid(format!("invalid {label}")));
    }
    Ok(v.clamp(0.0, 16_384.0))
}

fn validate_delta(val: Option<f64>) -> Result<f64> {
    let v = val.unwrap_or(0.0);
    if !v.is_finite() {
        return Err(OsMiniError::Invalid("invalid scroll delta".into()));
    }
    Ok(v.clamp(-10_000.0, 10_000.0))
}

fn validate_button(raw: Option<&str>) -> Result<(&'static str, u32)> {
    match raw.unwrap_or("left") {
        "left" => Ok(("left", 1)),
        "right" => Ok(("right", 2)),
        "middle" => Ok(("middle", 4)),
        "back" => Ok(("back", 8)),
        "forward" => Ok(("forward", 16)),
        "none" => Ok(("none", 0)),
        _ => Err(OsMiniError::Invalid("invalid mouse button".into())),
    }
}

fn key_virtual_code(key: &str) -> (&str, u32) {
    match key {
        "Enter" => ("Enter", 13),
        "Tab" => ("Tab", 9),
        "Escape" | "Esc" => ("Escape", 27),
        "Backspace" => ("Backspace", 8),
        "Delete" => ("Delete", 46),
        "Insert" => ("Insert", 45),
        "ArrowLeft" => ("ArrowLeft", 37),
        "ArrowUp" => ("ArrowUp", 38),
        "ArrowRight" => ("ArrowRight", 39),
        "ArrowDown" => ("ArrowDown", 40),
        "PageUp" => ("PageUp", 33),
        "PageDown" => ("PageDown", 34),
        "Home" => ("Home", 36),
        "End" => ("End", 35),
        "Space" | " " => (" ", 32),
        "Shift" => ("Shift", 16),
        "Control" => ("Control", 17),
        "Alt" => ("Alt", 18),
        "Meta" => ("Meta", 91),
        "CapsLock" => ("CapsLock", 20),
        "F1" => ("F1", 112),
        "F2" => ("F2", 113),
        "F3" => ("F3", 114),
        "F4" => ("F4", 115),
        "F5" => ("F5", 116),
        "F6" => ("F6", 117),
        "F7" => ("F7", 118),
        "F8" => ("F8", 119),
        "F9" => ("F9", 120),
        "F10" => ("F10", 121),
        "F11" => ("F11", 122),
        "F12" => ("F12", 123),
        other => {
            if other.chars().count() == 1 {
                let b = other.as_bytes()[0];
                let vk = if b.is_ascii_alphanumeric() {
                    b.to_ascii_uppercase() as u32
                } else {
                    0
                };
                (other, vk)
            } else {
                (other, 0)
            }
        }
    }
}

fn validate_input(req: &InputRequest) -> Result<ValidatedInput> {
    let modifiers = parse_modifiers(req.modifiers.as_ref())?;
    match req.kind.as_str() {
        "click" => {
            let x = validate_coord(req.x, None, "x")?;
            let y = validate_coord(req.y, None, "y")?;
            let (button, btn_mask) = validate_button(req.button.as_deref())?;
            let click_count = req.click_count.unwrap_or(1).clamp(1, 3);
            Ok(ValidatedInput::MouseEvents(vec![
                json!({
                    "type": "mouseMoved",
                    "x": x,
                    "y": y,
                    "modifiers": modifiers
                }),
                json!({
                    "type": "mousePressed",
                    "x": x,
                    "y": y,
                    "button": button,
                    "buttons": btn_mask,
                    "clickCount": click_count,
                    "modifiers": modifiers
                }),
                json!({
                    "type": "mouseReleased",
                    "x": x,
                    "y": y,
                    "button": button,
                    "buttons": 0,
                    "clickCount": click_count,
                    "modifiers": modifiers
                }),
            ]))
        }
        "mousedown" => {
            let x = validate_coord(req.x, None, "x")?;
            let y = validate_coord(req.y, None, "y")?;
            let (button, btn_mask) = validate_button(req.button.as_deref())?;
            let click_count = req.click_count.unwrap_or(1).clamp(1, 3);
            let buttons = req.buttons.unwrap_or(btn_mask);
            Ok(ValidatedInput::MouseEvents(vec![json!({
                "type": "mousePressed",
                "x": x,
                "y": y,
                "button": button,
                "buttons": buttons,
                "clickCount": click_count,
                "modifiers": modifiers
            })]))
        }
        "mouseup" => {
            let x = validate_coord(req.x, None, "x")?;
            let y = validate_coord(req.y, None, "y")?;
            let (button, _) = validate_button(req.button.as_deref())?;
            let click_count = req.click_count.unwrap_or(1).clamp(1, 3);
            let buttons = req.buttons.unwrap_or(0);
            Ok(ValidatedInput::MouseEvents(vec![json!({
                "type": "mouseReleased",
                "x": x,
                "y": y,
                "button": button,
                "buttons": buttons,
                "clickCount": click_count,
                "modifiers": modifiers
            })]))
        }
        "mousemove" => {
            let x = validate_coord(req.x, None, "x")?;
            let y = validate_coord(req.y, None, "y")?;
            let buttons = req.buttons.unwrap_or(0);
            Ok(ValidatedInput::MouseEvents(vec![json!({
                "type": "mouseMoved",
                "x": x,
                "y": y,
                "buttons": buttons,
                "modifiers": modifiers
            })]))
        }
        "wheel" => {
            let x = validate_coord(req.x, Some(VIEWPORT_WIDTH as f64 / 2.0), "x")?;
            let y = validate_coord(req.y, Some(VIEWPORT_HEIGHT as f64 / 2.0), "y")?;
            let delta_x = validate_delta(req.delta_x)?;
            let delta_y = validate_delta(req.delta_y)?;
            Ok(ValidatedInput::MouseEvents(vec![json!({
                "type": "mouseWheel",
                "x": x,
                "y": y,
                "deltaX": delta_x,
                "deltaY": delta_y,
                "modifiers": modifiers
            })]))
        }
        "key" => {
            let raw_key = req
                .key
                .as_deref()
                .filter(|k| !k.is_empty())
                .ok_or_else(|| OsMiniError::Invalid("missing key".into()))?;
            if raw_key.len() > 32 {
                return Err(OsMiniError::Invalid("invalid key".into()));
            }
            let (norm_key, vk) = key_virtual_code(raw_key);
            let mut down = json!({
                "type": "keyDown",
                "key": norm_key,
                "windowsVirtualKeyCode": vk,
                "nativeVirtualKeyCode": vk,
                "modifiers": modifiers,
            });
            let mut up = json!({
                "type": "keyUp",
                "key": norm_key,
                "windowsVirtualKeyCode": vk,
                "nativeVirtualKeyCode": vk,
                "modifiers": modifiers,
            });
            if let Some(code) = req.code.as_deref().filter(|c| !c.is_empty() && c.len() <= 32) {
                down["code"] = json!(code);
                up["code"] = json!(code);
            }
            // Emit character text only when no Alt/Ctrl/Meta shortcut modifier is held.
            if modifiers & 7 == 0 {
                if norm_key == "Enter" {
                    down["text"] = json!("\r");
                    down["unmodifiedText"] = json!("\r");
                } else if norm_key.chars().count() == 1 {
                    down["text"] = json!(norm_key);
                    down["unmodifiedText"] = json!(norm_key);
                }
            }
            Ok(ValidatedInput::KeyEvents { down, up })
        }
        "text" | "paste" => {
            let text = req
                .text
                .as_deref()
                .ok_or_else(|| OsMiniError::Invalid("missing text".into()))?;
            if text.len() > MAX_INPUT_TEXT_BYTES {
                return Err(OsMiniError::Limit("input text is too large".into()));
            }
            Ok(ValidatedInput::InsertText(text.to_string()))
        }
        "navigate" => {
            let raw_url = req
                .url
                .as_deref()
                .ok_or_else(|| OsMiniError::Invalid("missing url".into()))?;
            Ok(ValidatedInput::Navigate(validate_http_url(raw_url)?))
        }
        "back" => Ok(ValidatedInput::Back),
        "reload" => Ok(ValidatedInput::Reload),
        _ => Err(OsMiniError::Invalid("unsupported input kind".into())),
    }
}

struct CdpSessionLoop {
    ws: WsStream,
    next_id: u64,
    active_target_id: String,
    active_cdp_session_id: String,
    known_targets: HashSet<String>,
    previous_targets: Vec<String>,
    pending_acks: VecDeque<(String, i64)>,
    pending_popup_target: Option<String>,
    pending_closed_target: Option<String>,
    need_seed_frame: bool,
    seed_deadline: Option<Instant>,
    shared: Arc<SyncMutex<SharedState>>,
}

impl CdpSessionLoop {
    async fn connect(ws_url: &str, shared: Arc<SyncMutex<SharedState>>) -> Result<Self> {
        let (ws, _) = connect_async_with_config(ws_url, None, true)
            .await
            .map_err(|e| OsMiniError::Other(format!("CDP websocket connect failed: {e}")))?;
        Ok(Self {
            ws,
            next_id: 1,
            active_target_id: String::new(),
            active_cdp_session_id: String::new(),
            known_targets: HashSet::new(),
            previous_targets: Vec::new(),
            pending_acks: VecDeque::new(),
            pending_popup_target: None,
            pending_closed_target: None,
            need_seed_frame: false,
            seed_deadline: None,
            shared,
        })
    }

    async fn initialize(&mut self, url: &str) -> Result<()> {
        let targets = self
            .call_with_timeout(None, "Target.getTargets", json!({}), CDP_CALL_TIMEOUT)
            .await?;
        let mut first_page: Option<String> = None;
        if let Some(infos) = targets.get("targetInfos").and_then(Value::as_array) {
            for info in infos {
                if info.get("type").and_then(Value::as_str) == Some("page") {
                    if let Some(id) = info.get("targetId").and_then(Value::as_str) {
                        self.known_targets.insert(id.to_string());
                        if first_page.is_none() {
                            first_page = Some(id.to_string());
                        }
                    }
                }
            }
        }
        let target_id = match first_page {
            Some(id) => id,
            None => {
                let created = self
                    .call_with_timeout(
                        None,
                        "Target.createTarget",
                        json!({"url": "about:blank"}),
                        CDP_CALL_TIMEOUT,
                    )
                    .await?;
                let id = created
                    .get("targetId")
                    .and_then(Value::as_str)
                    .ok_or_else(|| OsMiniError::Other("browser did not create a page target".into()))?
                    .to_string();
                self.known_targets.insert(id.clone());
                id
            }
        };

        self.switch_to_target(&target_id, false).await?;
        let _ = self
            .call_with_timeout(
                None,
                "Target.setDiscoverTargets",
                json!({"discover": true}),
                CDP_CALL_TIMEOUT,
            )
            .await;
        self.call_page("Page.navigate", json!({"url": url})).await?;
        self.need_seed_frame = true;
        self.seed_deadline = Some(Instant::now() + SEED_FRAME_DELAY);
        self.flush_pending().await;
        Ok(())
    }

    async fn run(
        mut self,
        mut cmd_rx: mpsc::Receiver<SessionCommand>,
        mut child: Child,
        stage: StageDir,
        lease: ProfileLease,
        shared: Arc<SyncMutex<SharedState>>,
        idle_timeout: Duration,
    ) {
        let mut idle_tick = tokio::time::interval(IDLE_CHECK_INTERVAL);
        idle_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

        loop {
            self.flush_pending().await;

            let seed_deadline = self.seed_deadline;
            let seed_sleep = async move {
                match seed_deadline {
                    Some(deadline) => {
                        tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)).await
                    }
                    None => std::future::pending::<()>().await,
                }
            };

            tokio::select! {
                cmd = cmd_rx.recv() => {
                    match cmd {
                        Some(SessionCommand::Input { action, reply }) => {
                            let res = self.handle_input(action).await;
                            let _ = reply.send(res);
                        }
                        Some(SessionCommand::Close) | None => {
                            break;
                        }
                    }
                }
                msg = self.ws.next() => {
                    match msg {
                        Some(Ok(Message::Text(text))) => {
                            if let Ok(value) = serde_json::from_str::<Value>(text.as_str()) {
                                self.handle_event(&value);
                            }
                        }
                        Some(Ok(Message::Binary(bin))) => {
                            if let Ok(value) = serde_json::from_slice::<Value>(&bin) {
                                self.handle_event(&value);
                            }
                        }
                        Some(Ok(Message::Ping(_))) | Some(Ok(Message::Pong(_))) | Some(Ok(Message::Frame(_))) => {}
                        Some(Ok(Message::Close(_))) | Some(Err(_)) | None => {
                            break;
                        }
                    }
                }
                _ = seed_sleep => {
                    self.capture_seed_frame().await;
                }
                _ = idle_tick.tick() => {
                    if shared.lock().last_activity.elapsed() >= idle_timeout {
                        break;
                    }
                    if child.try_wait().ok().flatten().is_some() {
                        break;
                    }
                }
            }
        }

        self.close_browser().await;
        let exited = tokio::time::timeout(BROWSER_CLOSE_TIMEOUT, child.wait()).await;
        if !matches!(exited, Ok(Ok(_))) {
            if child.try_wait().ok().flatten().is_none() {
                crate::adapters::kill_process_tree(&mut child).await;
            }
            let _ = child.wait().await;
        }
        drop(stage);
        drop(lease);
        let mut s = shared.lock();
        s.active = false;
        s.frame_b64 = None;
    }

    async fn handle_input(&mut self, action: ValidatedInput) -> Result<String> {
        match action {
            ValidatedInput::MouseEvents(events) => {
                let mut should_refresh = false;
                for ev in events {
                    if ev.get("type").and_then(Value::as_str) != Some("mouseMoved") {
                        should_refresh = true;
                    }
                    self.call_page("Input.dispatchMouseEvent", ev).await?;
                }
                if should_refresh && self.seed_deadline.is_none() {
                    self.need_seed_frame = true;
                    self.seed_deadline = Some(Instant::now() + SEED_FRAME_DELAY);
                }
            }
            ValidatedInput::KeyEvents { down, up } => {
                self.call_page("Input.dispatchKeyEvent", down).await?;
                self.call_page("Input.dispatchKeyEvent", up).await?;
                if self.seed_deadline.is_none() {
                    self.need_seed_frame = true;
                    self.seed_deadline = Some(Instant::now() + SEED_FRAME_DELAY);
                }
            }
            ValidatedInput::InsertText(text) => {
                self.call_page("Input.insertText", json!({"text": text}))
                    .await?;
                if self.seed_deadline.is_none() {
                    self.need_seed_frame = true;
                    self.seed_deadline = Some(Instant::now() + SEED_FRAME_DELAY);
                }
            }
            ValidatedInput::Navigate(url) => {
                self.call_page("Page.navigate", json!({"url": url})).await?;
                self.shared.lock().url = url;
                self.need_seed_frame = true;
                self.seed_deadline = Some(Instant::now() + SEED_FRAME_DELAY);
            }
            ValidatedInput::Back => {
                let hist = self
                    .call_page("Page.getNavigationHistory", json!({}))
                    .await?;
                let idx = hist
                    .get("currentIndex")
                    .and_then(Value::as_i64)
                    .unwrap_or(0);
                if idx > 0 {
                    if let Some(entry_id) = hist
                        .get("entries")
                        .and_then(Value::as_array)
                        .and_then(|arr| arr.get((idx - 1) as usize))
                        .and_then(|e| e.get("id"))
                        .and_then(Value::as_i64)
                    {
                        self.call_page(
                            "Page.navigateToHistoryEntry",
                            json!({"entryId": entry_id}),
                        )
                        .await?;
                        self.refresh_url_from_history().await;
                        self.need_seed_frame = true;
                        self.seed_deadline = Some(Instant::now() + SEED_FRAME_DELAY);
                    }
                }
            }
            ValidatedInput::Reload => {
                self.call_page("Page.reload", json!({})).await?;
                self.need_seed_frame = true;
                self.seed_deadline = Some(Instant::now() + SEED_FRAME_DELAY);
            }
        }
        self.flush_pending().await;
        Ok(self.shared.lock().url.clone())
    }

    async fn switch_to_target(&mut self, target_id: &str, push_old: bool) -> Result<()> {
        let old_target = self.active_target_id.clone();
        let old_sid = self.active_cdp_session_id.clone();
        if old_target == target_id && !old_sid.is_empty() {
            return Ok(());
        }
        if !old_sid.is_empty() {
            let _ = self
                .send_fire_and_forget(Some(&old_sid), "Page.stopScreencast", json!({}))
                .await;
        }
        let attach = self
            .call_with_timeout(
                None,
                "Target.attachToTarget",
                json!({"targetId": target_id, "flatten": true}),
                CDP_CALL_TIMEOUT,
            )
            .await?;
        let new_sid = attach
            .get("sessionId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| OsMiniError::Other("failed to attach to browser page target".into()))?
            .to_string();
        if push_old && !old_target.is_empty() && old_target != target_id {
            self.previous_targets.retain(|id| id != &old_target);
            self.previous_targets.push(old_target);
        }
        self.active_target_id = target_id.to_string();
        self.active_cdp_session_id = new_sid;
        let _ = self.call_page("Page.enable", json!({})).await;
        let _ = self
            .call_page(
                "Emulation.setDeviceMetricsOverride",
                json!({
                    "width": VIEWPORT_WIDTH,
                    "height": VIEWPORT_HEIGHT,
                    "deviceScaleFactor": 1,
                    "mobile": false
                }),
            )
            .await;
        let _ = self.start_screencast().await;
        self.refresh_url_from_history().await;
        self.need_seed_frame = true;
        self.seed_deadline = Some(Instant::now() + SEED_FRAME_DELAY);
        Ok(())
    }

    async fn start_screencast(&mut self) -> Result<()> {
        self.call_page(
            "Page.startScreencast",
            json!({
                "format": "jpeg",
                "quality": 70,
                "maxWidth": VIEWPORT_WIDTH,
                "maxHeight": VIEWPORT_HEIGHT,
                "everyNthFrame": 1
            }),
        )
        .await?;
        Ok(())
    }

    async fn refresh_url_from_history(&mut self) {
        if let Ok(hist) = self
            .call_page("Page.getNavigationHistory", json!({}))
            .await
        {
            if let Some(idx) = hist.get("currentIndex").and_then(Value::as_u64) {
                if let Some(url) = hist
                    .get("entries")
                    .and_then(Value::as_array)
                    .and_then(|arr| arr.get(idx as usize))
                    .and_then(|e| e.get("url"))
                    .and_then(Value::as_str)
                {
                    if !url.is_empty() && url != "about:blank" {
                        self.shared.lock().url = url.to_string();
                    }
                }
            }
        }
    }

    async fn capture_seed_frame(&mut self) {
        if !self.need_seed_frame {
            self.seed_deadline = None;
            return;
        }
        self.need_seed_frame = false;
        self.seed_deadline = None;
        if let Ok(res) = self
            .call_page(
                "Page.captureScreenshot",
                json!({"format": "jpeg", "quality": 70}),
            )
            .await
        {
            if let Some(data) = res.get("data").and_then(Value::as_str) {
                if !data.is_empty() {
                    let mut s = self.shared.lock();
                    s.frame_b64 = Some(data.to_string());
                    s.width = VIEWPORT_WIDTH;
                    s.height = VIEWPORT_HEIGHT;
                }
            }
        }
    }

    async fn flush_pending(&mut self) {
        while let Some((cdp_sid, ack_id)) = self.pending_acks.pop_front() {
            let _ = self
                .send_fire_and_forget(
                    Some(&cdp_sid),
                    "Page.screencastFrameAck",
                    json!({"sessionId": ack_id}),
                )
                .await;
        }
        if let Some(popup_id) = self.pending_popup_target.take() {
            let _ = self.switch_to_target(&popup_id, true).await;
        }
        if self.pending_closed_target.take().is_some() {
            let mut switched = false;
            while let Some(prev_id) = self.previous_targets.pop() {
                if self.switch_to_target(&prev_id, false).await.is_ok() {
                    switched = true;
                    break;
                }
            }
            if !switched {
                if let Ok(targets) = self
                    .call_with_timeout(None, "Target.getTargets", json!({}), CDP_CALL_TIMEOUT)
                    .await
                {
                    if let Some(fallback_id) = targets
                        .get("targetInfos")
                        .and_then(Value::as_array)
                        .and_then(|infos| {
                            infos.iter().find_map(|info| {
                                (info.get("type").and_then(Value::as_str) == Some("page"))
                                    .then(|| info.get("targetId").and_then(Value::as_str))
                                    .flatten()
                                    .map(str::to_string)
                            })
                        })
                    {
                        let _ = self.switch_to_target(&fallback_id, false).await;
                    }
                }
            }
        }
    }

    fn handle_event(&mut self, value: &Value) {
        let Some(method) = value.get("method").and_then(Value::as_str) else {
            return;
        };
        let event_sid = value
            .get("sessionId")
            .and_then(Value::as_str)
            .unwrap_or("");
        let params = &value["params"];

        match method {
            "Page.screencastFrame" => {
                if let Some(ack_id) = params.get("sessionId").and_then(Value::as_i64) {
                    if !event_sid.is_empty() {
                        self.pending_acks.push_back((event_sid.to_string(), ack_id));
                    }
                }
                if event_sid == self.active_cdp_session_id {
                    if let Some(data) = params.get("data").and_then(Value::as_str) {
                        if !data.is_empty() {
                            let meta = &params["metadata"];
                            let w = json_dim(meta.get("deviceWidth")).unwrap_or(VIEWPORT_WIDTH);
                            let h = json_dim(meta.get("deviceHeight")).unwrap_or(VIEWPORT_HEIGHT);
                            let mut s = self.shared.lock();
                            s.frame_b64 = Some(data.to_string());
                            s.width = w;
                            s.height = h;
                            drop(s);
                            self.need_seed_frame = false;
                            self.seed_deadline = None;
                        }
                    }
                }
            }
            "Page.frameNavigated" => {
                if event_sid == self.active_cdp_session_id {
                    if let Some(frame) = params.get("frame") {
                        if frame.get("parentId").is_none() {
                            if let Some(url) = frame.get("url").and_then(Value::as_str) {
                                if !url.is_empty() {
                                    self.shared.lock().url = url.to_string();
                                }
                            }
                        }
                    }
                }
            }
            "Page.navigatedWithinDocument" => {
                if event_sid == self.active_cdp_session_id {
                    if let Some(url) = params.get("url").and_then(Value::as_str) {
                        if !url.is_empty() {
                            self.shared.lock().url = url.to_string();
                        }
                    }
                }
            }
            "Page.loadEventFired" => {
                if event_sid == self.active_cdp_session_id && self.shared.lock().frame_b64.is_none()
                {
                    self.need_seed_frame = true;
                    self.seed_deadline = Some(Instant::now() + Duration::from_millis(150));
                }
            }
            "Target.targetInfoChanged" => {
                if let Some(info) = params.get("targetInfo") {
                    let tid = info.get("targetId").and_then(Value::as_str).unwrap_or("");
                    if tid == self.active_target_id {
                        if let Some(url) = info.get("url").and_then(Value::as_str) {
                            if !url.is_empty() && url != "about:blank" {
                                self.shared.lock().url = url.to_string();
                            }
                        }
                    }
                }
            }
            "Target.targetCreated" => {
                if let Some(info) = params.get("targetInfo") {
                    if info.get("type").and_then(Value::as_str) == Some("page") {
                        if let Some(tid) = info.get("targetId").and_then(Value::as_str) {
                            if !tid.is_empty()
                                && self.known_targets.insert(tid.to_string())
                                && tid != self.active_target_id
                            {
                                self.pending_popup_target = Some(tid.to_string());
                            }
                        }
                    }
                }
            }
            "Target.targetDestroyed" => {
                if let Some(tid) = params.get("targetId").and_then(Value::as_str) {
                    self.known_targets.remove(tid);
                    self.previous_targets.retain(|id| id != tid);
                    if tid == self.active_target_id {
                        self.pending_closed_target = Some(tid.to_string());
                    }
                }
            }
            _ => {}
        }
    }

    async fn call_page(&mut self, method: &str, params: Value) -> Result<Value> {
        let sid = self.active_cdp_session_id.clone();
        if sid.is_empty() {
            return Err(OsMiniError::Other("no active browser page target".into()));
        }
        self.call_with_timeout(Some(&sid), method, params, CDP_CALL_TIMEOUT)
            .await
    }

    async fn send_fire_and_forget(
        &mut self,
        cdp_session: Option<&str>,
        method: &str,
        params: Value,
    ) -> Result<()> {
        let id = self.next_id;
        self.next_id += 1;
        let payload = match cdp_session {
            Some(sid) => json!({"id": id, "method": method, "params": params, "sessionId": sid}),
            None => json!({"id": id, "method": method, "params": params}),
        };
        self.ws
            .send(Message::Text(payload.to_string().into()))
            .await
            .map_err(|e| OsMiniError::Other(format!("CDP send failed: {e}")))
    }

    async fn call_with_timeout(
        &mut self,
        cdp_session: Option<&str>,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value> {
        let id = self.next_id;
        self.next_id += 1;
        let payload = match cdp_session {
            Some(sid) => json!({"id": id, "method": method, "params": params, "sessionId": sid}),
            None => json!({"id": id, "method": method, "params": params}),
        };
        self.ws
            .send(Message::Text(payload.to_string().into()))
            .await
            .map_err(|e| OsMiniError::Other(format!("CDP send failed: {e}")))?;

        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let msg = tokio::time::timeout_at(deadline, self.ws.next())
                .await
                .map_err(|_| OsMiniError::Timeout(timeout.as_millis() as u64))?;
            let Some(frame) = msg else {
                return Err(OsMiniError::Other("CDP websocket closed".into()));
            };
            let frame =
                frame.map_err(|e| OsMiniError::Other(format!("CDP websocket error: {e}")))?;
            let value: Value = match frame {
                Message::Text(text) => serde_json::from_str(text.as_str())?,
                Message::Binary(bin) => serde_json::from_slice(&bin)?,
                Message::Ping(_) | Message::Pong(_) | Message::Frame(_) => continue,
                Message::Close(_) => {
                    return Err(OsMiniError::Other("CDP websocket closed".into()));
                }
            };
            if value.get("id").and_then(Value::as_u64) == Some(id) {
                if let Some(err) = value.get("error") {
                    return Err(OsMiniError::Other(format!("CDP {method} failed: {err}")));
                }
                return Ok(value.get("result").cloned().unwrap_or(Value::Null));
            }
            self.handle_event(&value);
        }
    }

    async fn close_browser(&mut self) {
        if !self.active_cdp_session_id.is_empty() {
            let sid = self.active_cdp_session_id.clone();
            let _ = self
                .send_fire_and_forget(Some(&sid), "Page.stopScreencast", json!({}))
                .await;
        }
        let _ = self
            .call_with_timeout(None, "Browser.close", json!({}), Duration::from_secs(3))
            .await;
        let _ = self.ws.close(None).await;
    }
}

fn json_dim(value: Option<&Value>) -> Option<u32> {
    let raw = value?;
    let n = raw
        .as_u64()
        .or_else(|| raw.as_f64().filter(|f| f.is_finite() && *f > 0.0).map(|f| f.round() as u64))?;
    (n > 0 && n <= 16_384).then_some(n as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_http_and_https_urls_only() {
        assert_eq!(
            validate_http_url("https://example.com/login").unwrap(),
            "https://example.com/login"
        );
        assert_eq!(
            validate_http_url("http://127.0.0.1:8080/auth").unwrap(),
            "http://127.0.0.1:8080/auth"
        );
        for bad in [
            "",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "chrome://settings",
            "data:text/html,hi",
            "ftp://example.com",
            "not a url",
        ] {
            assert!(validate_http_url(bad).is_err(), "expected error for {bad:?}");
        }
    }

    #[test]
    fn validates_input_variants_and_modifiers() {
        let click: InputRequest = serde_json::from_value(json!({
            "session_id": "s1",
            "kind": "click",
            "x": 120.5,
            "y": 240.0
        }))
        .unwrap();
        match validate_input(&click).unwrap() {
            ValidatedInput::MouseEvents(evs) => {
                assert_eq!(evs.len(), 3);
                assert_eq!(evs[0]["type"], "mouseMoved");
                assert_eq!(evs[1]["type"], "mousePressed");
                assert_eq!(evs[2]["type"], "mouseReleased");
            }
            other => panic!("unexpected {other:?}"),
        }

        let wheel: InputRequest = serde_json::from_value(json!({
            "session_id": "s1",
            "kind": "wheel",
            "delta_y": 120.0
        }))
        .unwrap();
        match validate_input(&wheel).unwrap() {
            ValidatedInput::MouseEvents(evs) => {
                assert_eq!(evs.len(), 1);
                assert_eq!(evs[0]["type"], "mouseWheel");
                assert_eq!(evs[0]["deltaY"], 120.0);
            }
            other => panic!("unexpected {other:?}"),
        }

        let key_mask: InputRequest = serde_json::from_value(json!({
            "session_id": "s1",
            "kind": "key",
            "key": "Enter",
            "modifiers": 0
        }))
        .unwrap();
        match validate_input(&key_mask).unwrap() {
            ValidatedInput::KeyEvents { down, up } => {
                assert_eq!(down["type"], "keyDown");
                assert_eq!(down["windowsVirtualKeyCode"], 13);
                assert_eq!(down["text"], "\r");
                assert_eq!(up["type"], "keyUp");
                assert!(up.get("text").is_none());
            }
            other => panic!("unexpected {other:?}"),
        }

        let key_names: InputRequest = serde_json::from_value(json!({
            "session_id": "s1",
            "kind": "key",
            "key": "a",
            "modifiers": ["Ctrl", "Shift"]
        }))
        .unwrap();
        match validate_input(&key_names).unwrap() {
            ValidatedInput::KeyEvents { down, .. } => {
                assert_eq!(down["modifiers"], 10);
                assert!(down.get("text").is_none());
            }
            other => panic!("unexpected {other:?}"),
        }

        let paste: InputRequest = serde_json::from_value(json!({
            "session_id": "s1",
            "kind": "paste",
            "text": "hello"
        }))
        .unwrap();
        assert!(matches!(
            validate_input(&paste).unwrap(),
            ValidatedInput::InsertText(t) if t == "hello"
        ));

        let nav_bad: InputRequest = serde_json::from_value(json!({
            "session_id": "s1",
            "kind": "navigate",
            "url": "file:///etc/passwd"
        }))
        .unwrap();
        assert!(validate_input(&nav_bad).is_err());

        let too_big: InputRequest = serde_json::from_value(json!({
            "session_id": "s1",
            "kind": "text",
            "text": "x".repeat(MAX_INPUT_TEXT_BYTES + 1)
        }))
        .unwrap();
        assert!(validate_input(&too_big).is_err());
    }

    #[tokio::test]
    async fn inactive_frame_and_start_guardrails() {
        let mgr = SignInManager::new();
        let frame = mgr.frame("nonexistent").await;
        assert!(!frame.active);
        assert!(frame.frame_b64.is_none());

        let home = tempfile::tempdir().unwrap();
        let err = mgr
            .start(home.path(), "demo", "https://example.com")
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("Keep logins is off"),
            "unexpected error: {err}"
        );
        let err = mgr
            .start(home.path(), "demo", "file:///etc/passwd")
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("http or https"),
            "unexpected error: {err}"
        );
    }
}
