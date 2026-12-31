use super::speech::{speaking,summarize_activity};
use crate::kernel::Kernel;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use tokio::sync::watch;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all="lowercase")]
pub enum VoiceEngine {
    #[default]
    Mini,
    Windows,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompanionPrefs {
    #[serde(default)]
    pub auto_narrate: bool,
    #[serde(default)]
    pub custom_agents: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub muted_agents: Vec<String>,
    #[serde(default)]
    pub remote_enabled: bool,
    #[serde(default)]
    pub remote_upnp: bool,
    #[serde(default)]
    pub remote_token: Option<String>,
    #[serde(default)]
    pub remote_port: Option<u16>,
    #[serde(default = "default_true")]
    pub visible: bool,
    #[serde(default = "default_true")]
    pub bubble: bool,
    #[serde(default = "default_true")]
    pub talking_summary: bool,
    #[serde(default = "default_true")]
    pub speak_team_replies: bool,
    #[serde(default)]
    pub voice_engine: VoiceEngine,
    pub x: Option<i32>,
    pub y: Option<i32>,
}

fn default_true() -> bool {
    true
}

impl Default for CompanionPrefs {
    fn default() -> Self {
        Self {
            auto_narrate: false,
            custom_agents: Default::default(),
            muted_agents: Vec::new(),
            remote_enabled: false,
            remote_upnp: false,
            remote_token: None,
            remote_port: None,
            visible: true,
            bubble: true,
            talking_summary:true,
            speak_team_replies:true,
            voice_engine:VoiceEngine::Mini,
            x: None,
            y: None,
        }
    }
}

impl CompanionPrefs {
    pub fn load(home: &Path) -> Self {
        let path = prefs_path(home);
        std::fs::read_to_string(path)
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, home: &Path) {
        let path = prefs_path(home);
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(raw) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(path, raw + "\n");
        }
    }
}

fn prefs_path(home: &Path) -> PathBuf {
    home.join("companion.json")
}

#[derive(Debug, Clone)]
pub struct CompanionStatus {
    pub(crate) announcement:Option<Arc<super::team::voice::Bubble>>,
    pub talking_summary:bool,
    pub talking:bool,
    pub speech_text:String,
    changed:Option<std::time::Instant>,
    pub working: bool,
    pub port: u16,
    pub workspaces: usize,
    pub snapshots: usize,
    pub last_event: String,
    pub bubble_agent: String,
    pub bubble_text: String,
    pub header_text: String,
}

impl CompanionStatus {
    pub fn idle(port: u16) -> Self {
        let bubble = format!("Ready · :{port}");
        Self {
            announcement:None,
            talking_summary:true,talking:false,speech_text:"Ready when you are".into(),changed:None,
            working: false,
            port,
            workspaces: 1,
            snapshots: 0,
            last_event: String::new(),
            header_text: format!("OSminiAI v{} — Ready (:{port})", env!("CARGO_PKG_VERSION")),
            bubble_agent: String::new(),
            bubble_text: bubble,
        }
    }
}

#[derive(Clone)]
pub struct CompanionHub {
    inner: Arc<CompanionInner>,
}

#[derive(Debug,Clone,Copy)]
pub enum Focus {
    Dashboard(bool),
    Chat(i32,i32,i32,i32),
}

struct CompanionInner {
    team: super::team::Team,
    auth: super::auth::Auth,
    install: Mutex<super::install::Status>,
    runs: Mutex<Vec<super::launch::Run>>,
    scanner: Mutex<super::sessions::Scanner>,
    remote: super::remote::RemoteListener,
    home: PathBuf,
    desktop_available: bool,
    launched: AtomicBool,
    visible: AtomicBool,
    bubble: AtomicBool,
    highlight_until_ms: AtomicU32,
    port: AtomicU16,
    active: AtomicU32,
    last_activity_ms: AtomicU64,
    prefs: Mutex<CompanionPrefs>,
    feed: Mutex<super::feed::Feed>,
    status: Mutex<CompanionStatus>,
    update_message: Mutex<Option<String>>,
    shutdown_tx: watch::Sender<bool>,
    native_desktop: AtomicBool,
    focus_handler: Mutex<Option<std::sync::Arc<dyn Fn(Focus) + Send + Sync>>>,
}

impl CompanionHub {
    pub fn new(home: PathBuf, desktop_available: bool) -> (Self, watch::Receiver<bool>) {
        let prefs = CompanionPrefs::load(&home);
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let hub = Self {
            inner: Arc::new(CompanionInner {
                team: super::team::Team::new(home.clone()),
                auth: Default::default(),
                install: Default::default(),
                runs: Default::default(),
                scanner: Default::default(),
                remote: Default::default(),
                home,
                desktop_available,
                launched: AtomicBool::new(false),
                visible: AtomicBool::new(prefs.visible),
                bubble: AtomicBool::new(prefs.bubble),
                highlight_until_ms: AtomicU32::new(0),
                port: AtomicU16::new(7777),
                active: AtomicU32::new(0),
                last_activity_ms: AtomicU64::new(now_ms()),
                prefs: Mutex::new(prefs),
                feed: Mutex::default(),
                status: Mutex::new(CompanionStatus::idle(7777)),
                update_message: Mutex::new(None),
                shutdown_tx,
                native_desktop: AtomicBool::new(false),
                focus_handler: Mutex::new(None),
            }),
        };
        (hub, shutdown_rx)
    }

    /// Watch screen: connected-app runs as plain JSON.
    pub(crate) fn watch_runs(&self) -> serde_json::Value {
        serde_json::to_value(&*self.runs().lock()).unwrap_or_else(|_| serde_json::json!([]))
    }

    /// Watch screen: stop one connected-app run.
    pub(crate) fn watch_stop_run(&self, id: &str) -> Option<bool> {
        let mut runs = self.runs().lock();
        let run = runs.iter_mut().find(|r| r.watch_id() == id)?;
        Some(run.stop().is_ok())
    }

    pub(crate) fn team(&self) -> &super::team::Team {
        &self.inner.team
    }

    pub(crate) fn remote(&self) -> &super::remote::RemoteListener {
        &self.inner.remote
    }

    pub(super) fn auth(&self) -> &super::auth::Auth { &self.inner.auth }
    pub(super) fn install(&self) -> &Mutex<super::install::Status> {
        &self.inner.install
    }

    pub(super) fn runs(&self) -> &Mutex<Vec<super::launch::Run>> {
        &self.inner.runs
    }

    pub(super) fn logs(&self) -> PathBuf {
        if cfg!(test) {
            return self.inner.home.join("runs");
        }
        super::discovery::user_dir().as_deref().unwrap_or(&self.inner.home).join("runs")
    }

    pub(super) fn scanner(&self) -> &Mutex<super::sessions::Scanner> {
        &self.inner.scanner
    }

    pub(super) fn set_custom(&self, name: String, template: Option<String>) {
        let mut prefs = self.inner.prefs.lock();
        if let Some(line) = template {
            prefs.custom_agents.insert(name, line);
        } else {
            prefs.custom_agents.remove(&name);
        }
        prefs.save(&self.inner.home);
    }

    pub(super) fn auto(&self, on: bool) {
        let mut prefs = self.inner.prefs.lock();
        prefs.auto_narrate = on;
        prefs.save(&self.inner.home);
    }

    pub(super) fn prefs(&self) -> CompanionPrefs {
        self.inner.prefs.lock().clone()
    }

    pub(super) fn save_remote(&self, enabled: bool, upnp: bool, token: Option<String>) {
        let mut prefs = self.inner.prefs.lock();
        prefs.remote_enabled = enabled;
        prefs.remote_upnp = enabled && upnp;
        prefs.remote_token = token;
        prefs.save(&self.inner.home);
    }

    pub fn disabled() -> Self {
        Self::new(PathBuf::from("."), false).0
    }

    pub fn mark_launched(&self) {
        self.inner.launched.store(true, Ordering::SeqCst);
    }

    pub fn desktop_available(&self) -> bool {
        self.inner.desktop_available
    }

    pub fn launched(&self) -> bool {
        self.inner.launched.load(Ordering::SeqCst)
    }

    pub fn visible(&self) -> bool {
        self.inner.visible.load(Ordering::SeqCst)
    }

    pub fn bubble(&self) -> bool {
        self.inner.bubble.load(Ordering::SeqCst)
    }

    pub fn port(&self) -> u16 {
        self.inner.port.load(Ordering::SeqCst)
    }

    pub fn set_port(&self, port: u16) {
        self.inner.port.store(port, Ordering::SeqCst);
        self.refresh_status_text();
    }

    pub fn begin_request(&self) {
        self.inner.active.fetch_add(1, Ordering::SeqCst);
        self.inner
            .last_activity_ms
            .store(now_ms(), Ordering::SeqCst);
        self.refresh_status_text();
    }

    pub fn last_activity_ms(&self) -> u64 {
        self.inner.last_activity_ms.load(Ordering::SeqCst)
    }

    pub fn end_request(&self) {
        self.inner.active.fetch_sub(1, Ordering::SeqCst);
        self.refresh_status_text();
    }

    pub fn active_count(&self) -> u32 {
        self.inner.active.load(Ordering::SeqCst)
    }

    pub fn position(&self) -> (Option<i32>, Option<i32>) {
        let prefs = self.inner.prefs.lock();
        (prefs.x, prefs.y)
    }

    pub fn set_position(&self, x: i32, y: i32) {
        let mut prefs = self.inner.prefs.lock();
        prefs.x = Some(x);
        prefs.y = Some(y);
        prefs.save(&self.inner.home);
    }

    pub fn set_visible(&self, visible: bool) {
        self.inner.visible.store(visible, Ordering::SeqCst);
        let mut prefs = self.inner.prefs.lock();
        prefs.visible = visible;
        prefs.save(&self.inner.home);
        self.pulse_highlight();
    }

    pub fn set_bubble(&self, bubble: bool) {
        self.inner.bubble.store(bubble, Ordering::SeqCst);
        let mut prefs = self.inner.prefs.lock();
        prefs.bubble = bubble;
        prefs.save(&self.inner.home);
        self.pulse_highlight();
    }

    pub fn pulse_highlight(&self) {
        let until = now_ms().saturating_add(1400) as u32;
        self.inner.highlight_until_ms.store(until, Ordering::SeqCst);
    }

    pub fn highlighted(&self) -> bool {
        now_ms() as u32 <= self.inner.highlight_until_ms.load(Ordering::SeqCst)
    }

    pub fn request_shutdown(&self) {
        self.inner.shutdown_tx.send_replace(true);
    }

    pub fn set_native_desktop_focus(
        &self,
        handler: std::sync::Arc<dyn Fn(Focus) + Send + Sync>,
    ) {
        self.inner.native_desktop.store(true, Ordering::SeqCst);
        *self.inner.focus_handler.lock() = Some(handler);
    }

    pub fn native_desktop(&self) -> bool {
        self.inner.native_desktop.load(Ordering::SeqCst)
    }

    pub fn request_dashboard_focus(&self, agents: bool) -> bool {
        self.focus(Focus::Dashboard(agents))
    }
    pub(super) fn focus(&self,target:Focus)->bool{
        let handler = self.inner.focus_handler.lock().clone();
        if let Some(handler) = handler {
            handler(target);
            true
        } else {
            false
        }
    }

    pub fn shutdown_requested(&self) -> bool {
        *self.inner.shutdown_tx.borrow()
    }

    pub fn subscribe_shutdown(&self) -> watch::Receiver<bool> {
        self.inner.shutdown_tx.subscribe()
    }

    pub fn snapshot_status(&self) -> CompanionStatus {
        self.snapshot_with(self.inner.feed.lock().live().first(),true)
    }

    fn snapshot_with(&self, entry: Option<&super::feed::Entry>, local:bool) -> CompanionStatus {
        let mut status = self.inner.status.lock().clone();
        let approval = status.last_event.starts_with("Approve?");
        let updating = self.update_message().is_some();
        let entry = entry.filter(|_| !approval && !updating);
        if let Some(entry) = entry {
            status.speech_text = entry.line();
            status.working = entry.working();
            status.changed = Some(entry.start);
            status.bubble_text = truncate(&status.speech_text, 28);
            status.header_text = format!("OSminiAI - {}", status.speech_text);
        }
        status.talking_summary = self.talking_summary();
        status.talking = speaking(
            status.talking_summary,
            status.working,
            status.changed.map(|t| t.elapsed().as_millis()),
        );
        if status.talking_summary && (approval || !updating) {
            if let Some(entry) = entry {
                status.bubble_agent.clone_from(&entry.agent);
                status.bubble_text.clone_from(&entry.message);
            } else {
                status.bubble_text = status.speech_text.clone();
            }
        }
        if local && status.talking_summary && !approval && !updating {
            if let Some(item)=self.team().voice.current.lock().clone(){
                status.speech_text.clone_from(&item.line);
                status.bubble_text.clone_from(&item.line);
                status.bubble_agent.clear();
                status.talking=self.team().voice.playing.load(Ordering::Relaxed);
                status.announcement=Some(item);
            }
        }
        status
    }

    pub fn set_voice_engine(&self,engine:VoiceEngine){
        let mut prefs=self.inner.prefs.lock();
        prefs.voice_engine=engine;
        prefs.save(&self.inner.home);
    }

    pub fn set_speak_team_replies(&self,on:bool){
        let mut prefs=self.inner.prefs.lock();
        prefs.speak_team_replies=on;
        prefs.save(&self.inner.home);
    }

    pub fn talking_summary(&self)->bool{self.inner.prefs.lock().talking_summary}
    pub fn set_talking_summary(&self,on:bool){
        let mut prefs=self.inner.prefs.lock();
        prefs.talking_summary=on;
        if !on {self.team().voice.stop();}
        prefs.save(&self.inner.home);
        self.pulse_highlight();
    }

    pub fn set_update_message(&self, message: Option<String>) {
        *self.inner.update_message.lock() = message;
        self.refresh_status_text();
    }

    pub fn update_message(&self) -> Option<String> {
        self.inner.update_message.lock().clone()
    }

    pub fn refresh_from_kernel(&self, kernel: &Kernel) {
        let session = kernel.default_session().to_string();
        let workspaces = kernel.list_sessions().len();
        let snapshots = kernel
            .snapshot_list(&session)
            .map(|items| items.len())
            .unwrap_or(0);
        let approval=kernel.approval_alert();
        let ai=kernel.ai_summary();
        let recent=kernel.native_recent(1);
        let speech=summarize_activity(&recent,ai.as_deref(),approval.as_deref(),self.active_count()>0,self.port());
        let last_event=approval.or(ai).or_else(||recent.into_iter().next().map(|e|e.message)).unwrap_or_default();
        {
            let mut status=self.inner.status.lock();
            if status.speech_text!=speech{
                status.speech_text=speech;
                status.changed=Some(std::time::Instant::now());
            }
            status.workspaces = workspaces;
            status.snapshots = snapshots;
            status.last_event = last_event;
            status.port = self.port();
        }
        self.refresh_status_text();
    }

    fn refresh_status_text(&self) {
        let working = self.active_count() > 0;
        let port = self.port();
        let mut status = self.inner.status.lock();
        let was_working = status.working;
        status.working = working;
        status.port = port;
        let update_message = self.inner.update_message.lock().clone();
        status.bubble_text = if status.last_event.starts_with("Approve?") {
            truncate(&status.last_event, 28)
        } else if let Some(message) = update_message {
            message
        } else if working {
            if status.last_event.is_empty() {
                "Working...".into()
            } else {
                truncate(&format!("Working · {}", status.last_event), 28)
            }
        } else if status.snapshots > 0 {
            format!(
                "Ready · :{port} · {}/{}",
                status.workspaces, status.snapshots
            )
        } else {
            format!("Ready · :{port}")
        };
        status.header_text = if working {
            format!(
                "OSminiAI v{} — Working (:{port})",
                env!("CARGO_PKG_VERSION")
            )
        } else {
            format!("OSminiAI v{} — Ready (:{port})", env!("CARGO_PKG_VERSION"))
        };
        if was_working != working {
            drop(status);
            self.pulse_highlight();
        }
    }

    pub(crate) fn report(
        &self,
        kernel: &Kernel,
        input: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        self.report_from(kernel, input, "local")
    }

    pub(crate) fn redact_access_tokens(&self, store: crate::secrets::Store) -> crate::secrets::Store {
        store.with_tokens([self.team().token(), self.team().phone_token(), self.prefs().remote_token])
    }

    pub(crate) fn history(&self) -> serde_json::Value {
        let feed = self.inner.feed.lock();
        let prefs = self.inner.prefs.lock();
        json!(feed.history(&prefs.muted_agents))
    }

    pub(crate) fn clear_agent(&self, name: &str) {
        self.inner.feed.lock().clear_agent(name);
    }

    pub(crate) fn mute(&self, name: String, mute: bool) {
        let mut feed = self.inner.feed.lock();
        let mut prefs = self.inner.prefs.lock();
        prefs.muted_agents.retain(|n| n != &name);
        if mute {
            feed.silence(&name);
            prefs.muted_agents.push(name);
        }
        prefs.save(&self.inner.home);
    }

    pub(crate) fn report_from(&self, kernel: &Kernel, input: serde_json::Value, source: &str)
        -> Result<serde_json::Value, String> {
        let input = crate::secrets::scrub(&kernel.config().home, input);
        let result = {
            let mut feed = self.inner.feed.lock();
            let prefs = self.inner.prefs.lock();
            feed.receive(input.clone(), source, &prefs.muted_agents)?
        };
        self.remote().relay(self.port(), input);
        let entry = result.map(|(line, value, error)| {
            if error {
                self.pulse_highlight();
            }
            kernel.record("companion_status", None, line, value.clone());
            value
        });
        self.refresh_from_kernel(kernel);
        let mut response = self.api_value();
        response["entry"] = json!(entry);
        Ok(response)
    }

    pub fn api_value(&self) -> serde_json::Value {
        let mut feed = self.inner.feed.lock();
        let entries = feed.live();
        let status = self.snapshot_with(entries.first(),false);
        let agents: Vec<_> = entries.iter().map(|entry| entry.value()).collect();
        json!({
            "ok": true,
            "external_active": agents.first(),
            "external_agents": agents,
            "desktop_available": self.desktop_available(),
            "launched": self.launched(),
            "visible": self.visible(),
            "bubble": self.bubble(),
            "talking_summary":status.talking_summary,
            "speak_team_replies":self.prefs().speak_team_replies,
            "voice_engine":self.prefs().voice_engine,
            "voice_status":self.team().voice.status(&self.prefs()),
            "system_voice":if cfg!(windows) {"Windows voice"} else {"System voice"},
            "talking":status.talking,
            "speech":status.speech_text,
            "working": status.working,
            "active": self.active_count(),
            "port": status.port,
            "status": if status.bubble_agent.is_empty() { &status.bubble_text } else { &status.speech_text },
            "header": status.header_text,
            "workspaces": status.workspaces,
            "snapshots": status.snapshots,
        })
    }
}

fn truncate(text: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for (i, ch) in text.chars().enumerate() {
        if i >= max_chars {
            out.push_str("...");
            break;
        }
        out.push(ch);
    }
    out
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn env_disables_mini() -> bool {
    matches!(
        std::env::var("OSMINIAI_NO_MINI").ok().as_deref(),
        Some("1") | Some("true") | Some("TRUE") | Some("yes") | Some("YES")
    )
}

pub fn should_launch_desktop(no_mini: bool) -> bool {
    cfg!(windows) && !no_mini && !env_disables_mini()
}

#[test]
fn remote_upnp_preferences() {
    let dir = tempfile::tempdir().unwrap();
    let hub = CompanionHub::new(dir.path().to_owned(), false).0;
    assert!(!hub.prefs().remote_upnp);
    assert!(!serde_json::from_str::<CompanionPrefs>("{}").unwrap().remote_upnp);
    hub.save_remote(true, true, None);
    assert!(CompanionPrefs::load(dir.path()).remote_upnp);
    hub.save_remote(false, true, None);
    assert!(!CompanionPrefs::load(dir.path()).remote_upnp);
}

#[test]
fn speech_keeps_agent_separate_from_message() {
    let home = tempfile::tempdir().unwrap();
    let hub = CompanionHub::new(home.path().into(), false).0;
    hub.inner.feed.lock().receive(
        json!({"agent":"Build: local","message":"Tests: passing"}),
        "local",
        &[],
    ).unwrap();
    let status = hub.snapshot_status();
    assert_eq!(status.bubble_agent, "Build: local");
    assert_eq!(status.bubble_text, "Tests: passing");
    assert_eq!(status.speech_text, "Build: local: Tests: passing");
}
