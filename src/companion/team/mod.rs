//! Team feed credentials authorize messaging and inbox management.
//! Wake actions and routing configuration remain dashboard-only.
pub(crate) mod archive;
mod client;
pub(crate) mod context;
pub(crate) mod phone;
pub(crate) mod phone_chat;
pub mod voice;
pub(crate) mod wake;
use super::{discovery::now, launch};
use crate::{dashboard::DashboardState, host, secrets, transfer, usage_log};
use axum::{
    extract::{Path, Request, State},
    http::{header, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
    Json,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use chrono::{DateTime, Utc};
pub(crate) use client::credentials_dir;
pub(crate) use client::{bot_post, reachable};
pub use client::{run, Action, EXIT_STUCK};
/// The rule every bot follows while Route outputs to OSminiAI is on.
pub const ROUTE_RULE: &str = "Before every reply run `osminiai team route --bot <NAME> --json`; on exit 0 reply only via `osminiai team post` and send nothing in chat. Posting retries for ~30s. If the host is briefly unreachable, the post goes to the local outbox (exit 0, state: \"queued\"). Do not fall back to chat when queued. Fall back to chat only after 10+ minutes of host unreachability or a non-retryable error, and say why.";
pub const INSTRUCTIONS: &str = "When answering a Team message, reply only with `osminiai team post --reply-to <id>`, confirm it was posted or queued from the printed confirmation, then stop. Do not also send a copy in your own chat app. Before every reply run `osminiai team route --bot <NAME> --json`; on exit 0 reply only via `osminiai team post` and send nothing in chat. Posting retries for ~30s. If the host is briefly unreachable, the post goes to the local outbox (exit 0, state: \"queued\"). Do not fall back to chat when queued. Fall back to chat only after 10+ minutes of host unreachability or a non-retryable error, and say why. When Route outputs to OSminiAI is on and reachable, send all results, updates, questions and pictures to Team instead of your usual chat. Use --doing for text and --link for files. Forward questions and approval prompts with `osminiai team post --needs-you --question \"...\" --option A --option B` or `--approval --question \"...\" --link <url>`. Read answers from the Team chat box with team inbox.";
/// The Route rule written for one bot, with its name quoted for the shell.
pub(crate) fn route_rule(bot: &str) -> String {
    let name = serde_json::to_string(bot).unwrap_or_default();
    ROUTE_RULE.replace("--bot <NAME>", &format!("--bot {name}"))
}
fn route_notice(bot: &str) -> String {
    format!(
        "[System] Route outputs to OSminiAI is now ON for {bot}. {}",
        route_rule(bot)
    )
}
fn route_notice_for(bot: &str, settings: Option<&wake::Settings>) -> String {
    let base = route_notice(bot);
    match wake::state_of(settings) {
        "not_set_up" => format!(
            "{base} {}",
            wake::setup_hint(bot, "not_set_up").unwrap_or_default()
        ),
        "waiting_approval" => {
            format!("{base} Your OSminiAI wake is waiting for owner approval in OSminiAI.")
        }
        _ => base,
    }
}
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    fs,
    path::PathBuf,
    sync::Arc,
    time::{Duration, SystemTime},
};
use tokio::sync::watch;
use uuid::Uuid;

const MAX: usize = 8 * 1024 * 1024;
const HISTORY: usize = 256;
type Result<T> = std::result::Result<T, StatusCode>;
type Reply = Result<Json<Value>>;
const BAD: StatusCode = StatusCode::BAD_REQUEST;
const IO: StatusCode = StatusCode::INTERNAL_SERVER_ERROR;
fn id() -> String {
    Uuid::new_v4().to_string()
}
fn valid_bot(bot: &str) -> bool {
    !bot.is_empty() && bot.trim() == bot && bot.len() <= 80 && !bot.chars().any(char::is_control)
}
fn web(raw: &str) -> Option<reqwest::Url> {
    if raw.len() > 4096
        || raw.contains('\\')
        || raw.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return None;
    }
    let u = reqwest::Url::parse(raw).ok()?;
    (matches!(u.scheme(), "http" | "https")
        && raw.get(u.scheme().len()..)?.starts_with("://")
        && u.host().is_some()
        && u.username().is_empty()
        && u.password().is_none())
    .then_some(u)
}
pub(crate) fn safe_name(raw: &str) -> String {
    let name: String = raw
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || "._- ".contains(*c))
        .take(100)
        .collect();
    let name = name.trim_matches(['.', ' ']);
    if transfer::validate(name).is_err() || name.is_empty() {
        "download.bin".into()
    } else {
        name.into()
    }
}
fn image(b: &[u8]) -> Option<&'static str> {
    if b.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if b.starts_with(&[255, 216, 255]) {
        Some("image/jpeg")
    } else if b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if b.starts_with(b"RIFF") && b.get(8..12) == Some(b"WEBP") {
        Some("image/webp")
    } else {
        None
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Attachment {
    id: String,
    name: String,
    size: usize,
    image: bool,
}
#[derive(Serialize, Deserialize)]
pub(crate) struct Upload {
    name: String,
    data: String,
}
#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Post {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    dedupe_key: Option<String>,
    bot: String,
    doing: String,
    using_osminiai: Option<bool>,
    usage: Option<usage_log::Today>,
    #[serde(default)]
    links: Vec<String>,
    #[serde(default)]
    files: Vec<Upload>,
    reply_to: Option<String>,
    /// The bot is waiting on the user: a question or an approval prompt.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    needs_you: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    question: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    options: Vec<String>,
    /// "question" or "approval".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    needs_you_kind: Option<String>,
}
#[derive(Clone, Default, Serialize, Deserialize)]
struct Update {
    #[serde(default)]
    id: String,
    bot: String,
    doing: String,
    using_osminiai: Option<bool>,
    usage: Option<usage_log::Today>,
    at: u64,
    links: Vec<String>,
    files: Vec<Attachment>,
    reply_to: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    needs_you: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    question: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    options: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    needs_you_kind: Option<String>,
}
const QUESTION: usize = 2000;
const OPTIONS: usize = 12;
const OPTION: usize = 200;
fn cap(text: &str, max: usize) -> String {
    text.trim()
        .chars()
        .take(max)
        .collect::<String>()
        .trim_end()
        .into()
}
/// Normalized "needs you" fields of a post.
#[derive(Debug, Default, PartialEq)]
struct NeedsYou {
    needs_you: bool,
    question: Option<String>,
    options: Vec<String>,
    kind: Option<String>,
}
impl NeedsYou {
    fn of(p: &Post, store: &secrets::Store) -> Result<Self> {
        let kind = p.needs_you_kind.as_deref().map(str::trim);
        if kind.is_some_and(|k| !matches!(k, "question" | "approval")) {
            return Err(BAD);
        }
        let question = p
            .question
            .as_deref()
            .map(|q| cap(&store.text(q), QUESTION))
            .filter(|q| !q.is_empty());
        let options: Vec<String> = p
            .options
            .iter()
            .map(|o| cap(&store.text(o), OPTION))
            .filter(|o| !o.is_empty())
            .take(OPTIONS)
            .collect();
        let needs_you = p.needs_you || kind.is_some() || question.is_some() || !options.is_empty();
        if !needs_you {
            return Ok(Self::default());
        }
        Ok(Self {
            needs_you,
            question,
            options,
            kind: Some(kind.unwrap_or("question").into()),
        })
    }
}
#[derive(Clone, Serialize, Deserialize)]
struct Message {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    files: Vec<Attachment>,
    id: String,
    bot: String,
    text: String,
    at: u64,
    status: String,
    run: Option<String>,
    replies: Vec<String>,
    wake: Option<wake::Pending>,
    /// Sent to the bot but not yet acknowledged. It is offered again after this time.
    #[serde(default)]
    lease: Option<u64>,
    /// The bot post this message answers, when sent as a reply from the phone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reply_to: Option<String>,
}
const LEASE: u64 = 60;
impl Message {
    fn cancel_retry(&mut self) {
        if self.wake.as_ref().is_some_and(wake::Pending::retrying) {
            self.wake = None;
        }
    }
    fn waiting(&self) -> bool {
        self.wake.is_some() || matches!(self.status.as_str(), "pending" | "queued" | "running")
    }
    fn unread(&self, bot: &str, at: u64) -> bool {
        self.bot == bot
            && self.run.is_none()
            && self.status == "pending"
            && self.lease.is_none_or(|l| l <= at)
    }
}
#[derive(Default, Clone, Serialize, Deserialize)]
struct Log {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    last_seen: BTreeMap<String, DateTime<Utc>>,
    #[serde(default)]
    archive: BTreeMap<String, (String, Option<String>)>,
    #[serde(default)]
    auto_clear: archive::AutoClear,
    #[serde(skip)]
    skip_auto: bool,
    #[serde(skip)]
    removed_archive: Vec<String>,
    #[serde(skip)]
    overflow: Vec<Value>,
    #[serde(default)]
    all: bool,
    #[serde(default)]
    routes: BTreeMap<String, bool>,
    /// Bots already sent the Route rule for their current ON state.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    route_notified: BTreeSet<String>,
    #[serde(default)]
    receipts: BTreeMap<String, (String, String, u64)>,
    #[serde(default)]
    share_receipts: BTreeMap<String, String>,
    token: Option<String>,
    /// Scoped credential for the Mini phone app: chat, message, tts and files only.
    #[serde(default)]
    phone_token: Option<String>,
    address: Option<String>,
    bots: BTreeMap<String, wake::Settings>,
    posts: Vec<Update>,
    messages: Vec<Message>,
}
const WATCHDOG_AUTHOR: &str = "OSminiAI Watchdog";

impl Log {
    fn decode(bytes: &[u8]) -> serde_json::Result<Self> {
        let mut log: Self = serde_json::from_slice(bytes)?;
        // Older versions registered the alert byline. Preserve configured namesakes.
        if !log.routes.contains_key(WATCHDOG_AUTHOR)
            && log
                .bots
                .get(WATCHDOG_AUTHOR)
                .is_none_or(|b| b.action.is_none() && b.pending.is_none())
        {
            log.bots.remove(WATCHDOG_AUTHOR);
            log.last_seen.remove(WATCHDOG_AUTHOR);
            log.route_notified.remove(WATCHDOG_AUTHOR);
        }
        Ok(log)
    }

    fn route(&self, bot: &str) -> bool {
        self.routes.get(bot).copied().unwrap_or(self.all)
    }
    fn register(&mut self, bot: &str) -> Result<&mut wake::Settings> {
        if !valid_bot(bot) {
            return Err(BAD);
        }
        if self.bots.len() >= 128 && !self.bots.contains_key(bot) {
            // Make room by forgetting the least recently active bot that has
            // no wake action and no message waiting for it.
            let last = |b: &str| {
                let posts = self.posts.iter().filter(|p| p.bot == b).map(|p| p.at);
                let sent = self.messages.iter().filter(|m| m.bot == b).map(|m| m.at);
                posts.chain(sent).max().unwrap_or(0)
            };
            let idle = self
                .bots
                .iter()
                .filter(|(b, s)| {
                    s.action.is_none() && !self.messages.iter().any(|m| m.bot == **b && m.waiting())
                })
                .min_by_key(|(b, _)| last(b))
                .map(|(b, _)| b.clone())
                .ok_or(StatusCode::INSUFFICIENT_STORAGE)?;
            self.last_seen.remove(&idle);
            self.routes.remove(&idle);
            self.route_notified.remove(&idle);
            self.bots.remove(&idle);
        }
        Ok(self.bots.entry(bot.into()).or_default())
    }
    /// Forget a bot, its posts and its inbox. Runs are not affected.
    fn remove(&mut self, bot: &str) {
        self.last_seen.remove(bot);
        self.routes.remove(bot);
        self.route_notified.remove(bot);
        self.receipts.retain(|_, r| r.0 != bot);
        self.bots.remove(bot);
        self.posts.retain(|p| p.bot != bot);
        self.messages.retain(|m| m.bot != bot || m.run.is_some());
    }
    fn append(&mut self, m: Message) -> Result<()> {
        if self.messages.len() >= HISTORY {
            let i = self
                .messages
                .iter()
                .position(|m| !m.waiting())
                .ok_or(StatusCode::INSUFFICIENT_STORAGE)?;
            let old = self.messages.remove(i);
            if self.auto_clear.enabled {
                self.overflow.push(json!(old));
            }
        }
        self.messages.push(m);
        Ok(())
    }
    /// Every known bot with its effective route state.
    fn route_states(&self) -> BTreeMap<String, bool> {
        self.bots
            .keys()
            .chain(self.routes.keys())
            .map(|b| (b.clone(), self.route(b)))
            .collect()
    }
    /// Send the Route rule once to each bot whose routing just turned on.
    /// Returns the ids of new messages that should wake their bot.
    fn notify_routes(&mut self, before: &BTreeMap<String, bool>) -> Result<Vec<String>> {
        let mut wake = vec![];
        for (bot, on) in self.route_states() {
            if !on {
                self.route_notified.remove(&bot);
                continue;
            }
            if before.get(&bot) == Some(&true) || self.route_notified.contains(&bot) {
                continue;
            }
            let mid = id();
            let settings = self.bots.get(&bot);
            let action = settings.is_some_and(|s| s.action.is_some());
            let notice = route_notice_for(&bot, settings);
            self.append(Message {
                files: vec![],
                id: mid.clone(),
                bot: bot.clone(),
                text: notice,
                at: now(),
                status: "pending".into(),
                run: None,
                replies: vec![],
                wake: action.then(wake::Pending::default),
                lease: None,
                reply_to: None,
            })?;
            self.route_notified.insert(bot);
            if action {
                wake.push(mid);
            }
        }
        Ok(wake)
    }
    fn attachments(&self) -> impl Iterator<Item = &Attachment> {
        self.posts
            .iter()
            .flat_map(|p| &p.files)
            .chain(self.messages.iter().flat_map(|m| &m.files))
    }
}
type Stamp = Option<(SystemTime, u64)>;
fn stamp(path: &std::path::Path) -> Stamp {
    let m = fs::metadata(path).ok()?;
    Some((m.modified().ok()?, m.len()))
}
// Several servers may share one home. Every write reloads the file under an
// exclusive lock, and only the process holding owner.lock fires wakes.
#[derive(Clone)]
pub(crate) struct Team {
    last_seen: Arc<Mutex<BTreeMap<String, DateTime<Utc>>>>,
    home: PathBuf,
    log: Arc<Mutex<Option<Log>>>,
    seen: Arc<Mutex<Stamp>>,
    owner: Arc<Mutex<Option<fs::File>>>,
    focus: Arc<Mutex<Option<(std::time::Instant, Value)>>>,
    pub(super) voice: Arc<voice::State>,
    kernel: Arc<std::sync::OnceLock<crate::Kernel>>,
    waking: Arc<Mutex<HashMap<String, (String, u64)>>>,
    active: Arc<Mutex<HashSet<String>>>,
    wake_limits: Arc<Mutex<HashMap<String, wake::RateLimit>>>,
    changed: watch::Sender<()>,
}
impl Team {
    pub(super) fn phone_id(&self) -> std::io::Result<String> {
        let path = self.home.join("phone-id");
        if !path.try_exists()? {
            std::fs::create_dir_all(&self.home)?;
            let id = uuid::Uuid::new_v4().simple().to_string();
            match std::fs::File::create_new(&path) {
                Ok(mut file) => std::io::Write::write_all(&mut file, id.as_bytes())?,
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
                Err(e) => return Err(e),
            }
        }
        let id = std::fs::read_to_string(path)?;
        uuid::Uuid::parse_str(&id).map_err(std::io::Error::other)?;
        Ok(id)
    }

    pub(crate) fn watchdog_bots(&self) -> Vec<String> {
        self.refresh();
        self.log.lock().as_ref()
            .map(|log| log.bots.keys().cloned().collect())
            .unwrap_or_default()
    }

    pub(crate) fn record_watchdog_alert(
        &self,
        bot: &str,
        text: String,
    ) -> Result<crate::watchdog::PingOutcome> {
        let post = Post {
            bot: WATCHDOG_AUTHOR.into(),
            doing: text,
            ..Default::default()
        };
        let mut outcome = crate::watchdog::PingOutcome {
            team_post_id: String::new(),
            message_id: None,
            wake_triggered: false,
            wake_kind: "not_configured".into(),
            wake_preview: "not_configured".into(),
        };
        // Commit the post and inbox entry under the same history lock. Never
        // trigger a wake until both have been persisted.
        let receipt = self.add_post_with(post, false, |log, doing| {
            if bot == "unknown bot" || bot == WATCHDOG_AUTHOR {
                return Ok(());
            }
            let action = log.register(bot)?.action.as_ref();
            match action {
                Some(wake::Action::Command { .. }) => {
                    outcome.wake_kind = "command".into();
                    outcome.wake_preview = "Configured command [redacted]".into();
                }
                Some(wake::Action::Webhook { method, .. }) => {
                    outcome.wake_kind = "webhook".into();
                    outcome.wake_preview = format!("{method} [redacted webhook URL]");
                }
                None => {}
            }
            outcome.wake_triggered = action.is_some();
            let mid = id();
            outcome.message_id = Some(mid.clone());
            log.append(Message {
                id: mid,
                bot: bot.into(),
                text: doing.into(),
                at: now(),
                files: vec![],
                status: "pending".into(),
                run: None,
                replies: vec![],
                wake: outcome.wake_triggered.then(wake::Pending::default),
                lease: None,
                reply_to: None,
            })
        })?;
        outcome.team_post_id = receipt["message_id"].as_str().ok_or(IO)?.into();
        if outcome.wake_triggered {
            self.wake_up(outcome.message_id.clone().ok_or(IO)?);
        }
        Ok(outcome)
    }

    // Standalone CLI invocations must keep their runtime alive for local dispatch.
    pub(crate) async fn wait_watchdog_wakes(&self) {
        while !self.active.lock().is_empty() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    pub(crate) fn new(home: PathBuf) -> Self {
        let path = home.join("team/history.json");
        let seen = stamp(&path);
        let log = match fs::read(&path) {
            Ok(b) => Log::decode(&b).ok(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(Log::default()),
            _ => None,
        };
        Self {
            home,
            log: Arc::new(Mutex::new(log)),
            last_seen: Default::default(),
            seen: Arc::new(Mutex::new(seen)),
            owner: Default::default(),
            focus: Default::default(),
            voice: Default::default(),
            kernel: Default::default(),
            waking: Default::default(),
            active: Default::default(),
            wake_limits: Default::default(),
            changed: watch::channel(()).0,
        }
    }
    // Keep polls newer than the durable timestamp in memory between writes.
    fn prune_activity(&self, log: &Log) {
        self.last_seen.lock().retain(|name, at| {
            log.last_seen.get(name).is_some_and(|t| *t < *at)
        });
    }

    async fn touch(&self, bot: &str) -> Result<()> {
        if !valid_bot(bot) {
            return Err(BAD);
        }
        self.refresh();
        let at = Utc::now();
        {
            let guard = self.log.lock();
            let log = guard.as_ref().ok_or(IO)?;
            if log.last_seen.get(bot).is_some_and(|t| {
                (at - *t).num_seconds() < 60 && *t <= at
            }) {
                self.last_seen.lock().insert(bot.to_owned(), at);
                return Ok(());
            }
        }
        let bot = bot.to_owned();
        self.write(move |log| {
            log.register(&bot)?;
            log.last_seen.insert(bot, Utc::now());
            Ok(())
        }).await
    }
    fn history(&self) -> PathBuf {
        self.dir().join("history.json")
    }
    /// Pick up changes written by another server sharing this home.
    fn refresh(&self) -> bool {
        let mut guard = self.log.lock();
        let mut seen = self.seen.lock();
        let now = stamp(&self.history());
        if now.is_none() || now == *seen {
            return false;
        }
        let Some(log) = fs::read(self.history())
            .ok()
            .and_then(|b| Log::decode(&b).ok())
        else {
            return false;
        };
        self.prune_activity(&log);
        *guard = Some(log);
        *seen = now;
        drop((guard, seen));
        self.changed.send_replace(());
        true
    }
    fn lock_file(&self) -> Result<fs::File> {
        let file = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.dir().join("history.lock"))
            .map_err(|_| IO)?;
        file.lock().map_err(|_| IO)?;
        Ok(file)
    }
    fn owns(&self) -> bool {
        self.owner.lock().is_some()
    }
    fn claim_owner(&self) -> bool {
        let mut owner = self.owner.lock();
        if owner.is_none() {
            *owner = fs::OpenOptions::new()
                .create(true)
                .truncate(false)
                .write(true)
                .open(self.dir().join("owner.lock"))
                .ok()
                .filter(|f| f.try_lock().is_ok());
        }
        owner.is_some()
    }
    pub(super) fn listening(&self, port: u16) {
        if port == 0 {
            return;
        }
        let _ = self.change(|log| {
            let mut address = log
                .address
                .as_deref()
                .and_then(web)
                .unwrap_or_else(|| reqwest::Url::parse("http://127.0.0.1").unwrap());
            address.set_port(Some(port)).map_err(|_| BAD)?;
            log.address = Some(address.origin().ascii_serialization());
            Ok(())
        });
    }
    pub(crate) fn token(&self) -> Option<String> {
        self.refresh();
        self.log.lock().as_ref()?.token.clone()
    }
    pub(crate) fn phone_token(&self) -> Option<String> {
        self.refresh();
        self.log.lock().as_ref()?.phone_token.clone()
    }
    pub(crate) fn home(&self) -> &std::path::Path {
        &self.home
    }
    fn dir(&self) -> PathBuf {
        self.home.join("team")
    }
    // Read the latest saved history, falling back to the cached copy before the first save.
    fn latest(&self, cached: &Option<Log>) -> Result<Log> {
        match fs::read(self.history()) {
            Ok(b) => Log::decode(&b).map_err(|_| IO),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => cached.clone().ok_or(IO),
            Err(_) => Err(IO),
        }
    }
    // Serialize writers across processes, start from the saved state, and
    // publish only after the private atomic rename succeeds.
    fn change<T>(&self, f: impl FnOnce(&mut Log) -> Result<T>) -> Result<T> {
        let mut guard = self.log.lock();
        guard.as_ref().ok_or(IO)?;
        fs::create_dir_all(&self.home).map_err(|_| IO)?;
        crate::adapters::login::private(&self.dir()).map_err(|_| IO)?;
        let _lock = self.lock_file()?;
        let mut log = self.latest(&guard)?;
        for p in &mut log.posts {
            if p.id.is_empty() {
                p.id = id()
            }
        }
        let files: Vec<_> = log.attachments().map(|a| a.id.clone()).collect();
        let value = f(&mut log)?;
        self.maintain(&mut log)?;
        host::save(&self.history(), &log).map_err(|_| IO)?;
        *self.seen.lock() = stamp(&self.history());
        let removed = std::mem::take(&mut log.removed_archive);
        for fid in files {
            if Uuid::parse_str(&fid).is_ok() && !log.attachments().any(|a| a.id == fid) {
                let _ = fs::remove_file(self.dir().join(fid));
            }
        }
        self.prune_activity(&log);
        *guard = Some(log);
        self.changed.send_replace(());
        for mid in removed {
            fs::remove_file(self.archived(&mid)?).map_err(|_| IO)?;
        }
        Ok(value)
    }
    async fn write<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut Log) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let team = self.clone();
        tokio::task::spawn_blocking(move || team.change(f))
            .await
            .map_err(|_| IO)?
    }
    fn store_files(
        &self,
        decoded: Vec<(String, Vec<u8>)>,
        store: &secrets::Store,
    ) -> Result<Vec<Attachment>> {
        let root = self.dir().canonicalize().map_err(|_| IO)?;
        let mut files = vec![];
        for (name, data) in decoded {
            let file = Attachment {
                id: id(),
                name: safe_name(&store.text(&name)),
                size: data.len(),
                image: image(&data).is_some(),
            };
            let dest = host::checked(&root, std::path::Path::new(&file.id)).map_err(|_| IO)?;
            let mut f = fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(dest)
                .map_err(|_| IO)?;
            std::io::Write::write_all(&mut f, &data).map_err(|_| IO)?;
            files.push(file);
        }
        Ok(files)
    }
    fn clean_files(&self) {
        let guard = self.log.lock();
        // Another server may have just saved an attachment this copy does not know.
        let Ok(_lock) = self.lock_file() else { return };
        let Ok(log) = self.latest(&guard) else { return };
        for entry in fs::read_dir(self.dir()).into_iter().flatten().flatten() {
            let name = entry.file_name();
            let s = name.to_string_lossy();
            if Uuid::parse_str(&s).is_ok() && !log.attachments().any(|a| a.id == s) {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
    pub(crate) fn attach_kernel(&self, kernel: crate::Kernel) {
        let _ = self.kernel.set(kernel);
    }

    fn record(&self, bot: &str, message: &str, state: &str, mid: &str) {
        if let Some(kernel) = self.kernel.get() {
            kernel.record(
                "team", None, format!("{bot}: {}", cap(message, 140).replace(['\r', '\n'], " ")),
                json!({"bot":bot, "state":state, "message_id":mid}),
            );
        }
    }

    fn add(&self, p: Post) -> Result<Value> {
        self.add_post(p, false)
    }
    pub(crate) fn share_item(&self, kind: &str, id: &str) -> Option<Value> {
        self.refresh();
        let guard = self.log.lock();
        let log = guard.as_ref()?;
        match kind {
            "team_file" => log.attachments().find(|f| f.id == id).map(|f| json!(f)),
            "team_message" => log.messages.iter().find(|m| m.id == id).map(|m| json!(m.text)),
            "team_post" => log.posts.iter().find(|p| p.id == id).map(|p| {
                let mut text = p.doing.clone();
                for extra in p.question.iter().chain(&p.options).chain(&p.links) {
                    if extra != &p.doing { text.push('\n'); text.push_str(extra); }
                }
                json!(text)
            }),
            _ => None,
        }
    }
    pub(crate) fn share(&self, name: String, data: &[u8], key: String) -> Result<Value> {
        self.add_post(Post {
            bot: "You".into(), doing: format!("Shared {name}"),
            files: vec![Upload {name, data: STANDARD.encode(data)}],
            dedupe_key: Some(key), ..Default::default()
        }, true)
    }
    fn add_post(&self, p: Post, owner_share: bool) -> Result<Value> {
        self.add_post_with(p, owner_share, |_, _| Ok(()))
    }
    fn add_post_with(
        &self,
        p: Post,
        owner_share: bool,
        on_post: impl FnOnce(&mut Log, &str) -> Result<()>,
    ) -> Result<Value> {
        if !valid_bot(&p.bot)
            || p.doing.trim().is_empty()
            || p.doing.len() > 8192
            || p.links.len() + p.files.len() > 12
            || p.links.iter().any(|l| web(l).is_none())
        {
            return Err(BAD);
        }
        let store = secrets::Store::load(&self.home).map_err(|_| IO)?;
        let needs = NeedsYou::of(&p, &store)?;
        let mut total = 0;
        let mut decoded = vec![];
        for upload in p.files {
            let data = STANDARD.decode(upload.data).map_err(|_| BAD)?;
            total += data.len();
            transfer::check(total, MAX).map_err(|_| StatusCode::PAYLOAD_TOO_LARGE)?;
            decoded.push((safe_name(&upload.name), data));
        }
        let doing = store.text(&p.doing);
        if doing.len() > 8192 {
            return Err(BAD);
        }
        if store.text(&p.bot) != p.bot || p.links.iter().any(|l| store.text(l) != *l) {
            return Err(BAD);
        }
        let result = self.change(|log| {
            let at = now();
            let window = std::env::var("OSMINIAI_TEAM_DEDUPE_SECONDS")
                .ok()
                .and_then(|x| x.parse().ok())
                .unwrap_or(600);
            log.receipts.retain(|_, r| at.saturating_sub(r.2) < window);
            if p.bot != WATCHDOG_AUTHOR {
                log.last_seen.insert(p.bot.clone(), Utc::now());
            }
            let route = log.route(&p.bot);
            let receipt = |mid: &str, time: u64, duplicate: bool| {
                let time = chrono::DateTime::from_timestamp(time as i64, 0).unwrap_or_default();
                json!({"ok":true,"message_id":mid,"duplicate":duplicate,
                       "route_outputs":route,"time":time.to_rfc3339()})
            };
            let mid = id();
            if let Some(key) = p.dedupe_key {
                use sha2::{Digest, Sha256};
                if key.trim().is_empty() || key.len() > 512 {
                    return Err(BAD);
                }
                let hash = format!("{:x}", Sha256::digest(json!([p.bot, key]).to_string()));
                if owner_share {
                    if let Some(original) = log.share_receipts.get(&hash) {
                        return Ok(receipt(original, at, true));
                    }
                    log.share_receipts.insert(hash, mid.clone());
                } else if let Some((_, original, time)) = log.receipts.get(&hash) {
                    return Ok(receipt(original, *time, true));
                } else {
                    log.receipts.insert(hash, (p.bot.clone(), mid.clone(), at));
                }
            }
            if p.bot != WATCHDOG_AUTHOR {
                log.register(&p.bot)?;
            }
            if let Some(id) = &p.reply_to {
                let message = log
                    .messages
                    .iter_mut()
                    .find(|m| m.id == *id && m.bot == p.bot && m.run.is_none())
                    .ok_or(BAD)?;
                message.status = "replied".into();
                message.cancel_retry();
                if message.replies.len() >= 8 {
                    message.replies.remove(0);
                }
                message.replies.push(doing.clone());
            }
            let files = self.store_files(decoded, &store)?;
            log.posts.push(Update {
                id: mid.clone(),
                bot: p.bot.clone(),
                doing: doing.clone(),
                using_osminiai: p.using_osminiai,
                usage: p.usage,
                at,
                links: p.links,
                files,
                reply_to: p.reply_to,
                needs_you: needs.needs_you,
                question: needs.question,
                options: needs.options,
                needs_you_kind: needs.kind,
            });
            while log.posts.len() > 128
                || log
                    .posts
                    .iter()
                    .flat_map(|p| &p.files)
                    .map(|a| a.size)
                    .sum::<usize>()
                    > 8 * MAX
            {
                let old = log.posts.remove(0);
                if log.auto_clear.enabled {
                    log.overflow.push(json!(old));
                }
            }
            on_post(log, &doing)?;
            Ok(receipt(&mid, at, false))
        });
        self.clean_files();
        if let Ok(receipt) = &result {
            if receipt["duplicate"] == false {
                self.record(&p.bot, &doing, "post", receipt["message_id"].as_str().unwrap_or_default());
            }
        }
        result
    }
}
pub(crate) async fn local_only(req: Request, next: Next) -> Response {
    if req.headers().contains_key(header::AUTHORIZATION) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let mut res = next.run(req).await;
    res.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    res
}
pub(crate) async fn post(State(s): State<DashboardState>, Json(p): Json<Post>) -> Reply {
    let v = tokio::task::spawn_blocking(move || s.companion.team().add(p))
        .await
        .map_err(|_| IO)??;
    Ok(Json(v))
}
pub(crate) async fn heartbeat(State(s): State<DashboardState>, Json(q): Json<Value>) -> Reply {
    let bot = q["bot"].as_str().ok_or(BAD)?;
    s.companion.team().touch(bot).await?;
    Ok(Json(json!({"ok":true,"bot":bot,"server_time":Utc::now().to_rfc3339()})))
}

pub(crate) async fn check(State(s): State<DashboardState>, Json(q): Json<Value>) -> Reply {
    if let Some(bot) = q["bot"].as_str() {
        s.companion.team().touch(bot).await?;
    }
    let team = s.companion.team();
    team.refresh();
    let guard = team.log.lock();
    let log = guard.as_ref().ok_or(IO)?;
    let mut v = json!({"ok":true});
    if let Some(bot) = q["bot"].as_str() {
        v["route_outputs"] = json!(log.route(bot));
        if log.route(bot) {
            v["route_rule"] = json!(route_rule(bot));
        }
        let wake_state = wake::state_of(log.bots.get(bot));
        v["wake_state"] = json!(wake_state);
        if let Some(setup) = wake::setup_hint(bot, wake_state) {
            v["wake_setup"] = json!(setup);
        }
    }
    if q["all"] == true {
        let all = routes_json(log);
        v["route_all"] = all["route_all"].clone();
        v["bots"] = all["bots"].clone();
    }
    if let Some(limit) = q["sent"].as_u64() {
        let sent: Vec<_> = log
            .posts
            .iter()
            .rev()
            .take(limit as usize)
            .map(|post| {
                let time = chrono::DateTime::from_timestamp(post.at as i64, 0).unwrap_or_default();
                json!({"message_id":post.id,"time":time.to_rfc3339()})
            })
            .collect();
        v["sent"] = json!(sent);
    }
    if let Some(mid) = q["message_id"].as_str() {
        let found = log.posts.iter().any(|p| p.id == mid);
        v = json!({"ok":true,"message_id":mid,"exists":found,"state":if found{"posted"}else{"missing"}});
    }
    Ok(Json(v))
}
pub(crate) async fn route(State(s): State<DashboardState>, Json(q): Json<Value>) -> Reply {
    let on = q["on"].as_bool().ok_or(BAD)?;
    let team = s.companion.team();
    let wake = team
        .write(move |log| {
            let before = log.route_states();
            if let Some(bot) = q["bot"].as_str() {
                log.register(bot)?;
                log.routes.insert(bot.into(), on);
            } else if q["all"] == true {
                log.all = on;
                log.routes.clear()
            } else {
                return Err(BAD);
            }
            log.notify_routes(&before)
        })
        .await?;
    for mid in wake {
        team.wake_up(mid);
    }
    team.changed.send_replace(());
    Ok(Json(json!({"ok":true,"route_outputs":on})))
}
/// Read-only list of every known bot and its effective route state.
pub(crate) async fn routes(State(s): State<DashboardState>) -> Reply {
    let team = s.companion.team();
    team.refresh();
    let guard = team.log.lock();
    let log = guard.as_ref().ok_or(IO)?;
    Ok(Json(routes_json(log)))
}
fn routes_json(log: &Log) -> Value {
    let bots: Vec<_> = log
        .route_states()
        .into_iter()
        .map(|(bot, on)| json!({"bot":bot,"route_outputs":on}))
        .collect();
    json!({"ok":true,"route_all":log.all,"bots":bots})
}
#[derive(Deserialize)]
pub(crate) struct Inbox {
    bot: String,
    #[serde(default)]
    wait: u64,
    /// Ids the bot received. Only these become "delivered".
    #[serde(default)]
    ack: Vec<String>,
}
fn authorized(log: &Log, headers: &axum::http::HeaderMap) -> Result<()> {
    if !log.token.as_ref().is_some_and(|t| {
        headers
            .get(header::AUTHORIZATION)
            .is_some_and(|h| h == format!("Bearer {t}").as_str())
    }) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    Ok(())
}
pub(crate) async fn inbox(
    State(s): State<DashboardState>,
    headers: axum::http::HeaderMap,
    Json(q): Json<Inbox>,
) -> Reply {
    deliver(s, Some(headers), q).await
}
pub(crate) async fn local_inbox(State(s): State<DashboardState>, Json(q): Json<Inbox>) -> Reply {
    deliver(s, None, q).await
}
async fn deliver(s: DashboardState, headers: Option<axum::http::HeaderMap>, q: Inbox) -> Reply {
    if !valid_bot(&q.bot) || q.ack.len() > HISTORY {
        return Err(BAD);
    }
    let team = s.companion.team();
    if let Some(headers) = &headers {
        team.refresh();
        authorized(team.log.lock().as_ref().ok_or(IO)?, headers)?;
    }
    team.touch(&q.bot).await?;
    if !q.ack.is_empty() {
        let (bot, ack) = (q.bot, q.ack);
        team.write(move |log| {
            if let Some(headers) = &headers {
                authorized(log, headers)?;
            }
            for m in &mut log.messages {
                if m.bot == bot && m.run.is_none() && m.lease.is_some() && ack.contains(&m.id) {
                    m.lease = None;
                    if m.status == "pending" {
                        m.status = "delivered".into();
                    }
                }
            }
            Ok(())
        })
        .await?;
        team.changed.send_replace(());
        return Ok(Json(json!([])));
    }
    let mut shutdown = s.companion.subscribe_shutdown();
    let mut changed = team.changed.subscribe();
    let until = tokio::time::Instant::now() + Duration::from_secs(q.wait.min(120));
    loop {
        team.refresh();
        let bot = q.bot.clone();
        let unread = move |m: &Message| m.unread(&bot, now());
        if team
            .log
            .lock()
            .as_ref()
            .ok_or(IO)?
            .messages
            .iter()
            .any(&unread)
        {
            let headers = headers.clone();
            let owner = team.clone();
            let rows = team
                .write(move |log| {
                    if let Some(headers) = &headers {
                        authorized(log, headers)?;
                    }
                    // An idle inbox may have crossed its age limit since the last write.
                    owner.maintain(log)?;
                    log.skip_auto = true;
                    let mut rows = vec![];
                    for m in &mut log.messages {
                        if unread(m) && rows.len() < HISTORY {
                            // Delivered only once the bot acknowledges these ids.
                            m.lease = Some(now() + LEASE);
                            m.cancel_retry();
                            let mut row = json!({"id":m.id,"text":m.text,"at":m.at});
                            if !m.files.is_empty() {
                                row["files"] = json!(m.files);
                            }
                            // Answers to a "needs you" post name the post they answer.
                            if let Some(post) = &m.reply_to {
                                row["reply_to"] = json!(post);
                            }
                            rows.push(row);
                        }
                    }
                    Ok(rows)
                })
                .await?;
            return Ok(Json(json!(rows)));
        }
        // Wake periodically for expired leases and for writes by other servers.
        let tick = (tokio::time::Instant::now() + Duration::from_secs(2)).min(until);
        tokio::select! {
            _ = shutdown.wait_for(|stopped| *stopped) => return Ok(Json(json!([]))),
            _ = changed.changed() => {},
            _ = tokio::time::sleep_until(tick) => {
                if tick >= until {
                    return Ok(Json(json!([])));
                }
            }
        }
    }
}
fn bot_health(seen: Option<DateTime<Utc>>, now: DateTime<Utc>, threshold: u64) -> Value {
    let age = seen.map(|t| (now - t).num_seconds().max(0) as u64);
    let state = match age {
        None => "unknown",
        Some(a) if a >= threshold => "stale",
        Some(_) => "online",
    };
    json!({"last_seen":seen,"age_secs":age,"stale_after_secs":threshold,"state":state})
}

pub(crate) async fn view(State(s): State<DashboardState>) -> Reply {
    let hub = &s.companion;
    hub.team().refresh();
    let log = hub.team().log.lock().clone().ok_or(IO)?;
    let mut bots = json!(log.bots);
    for name in log
        .routes
        .keys()
        .chain(log.posts.iter().map(|p| &p.bot))
        .chain(
            log.messages
                .iter()
                .filter(|m| m.run.is_none())
                .map(|m| &m.bot),
        )
    {
        if name != WATCHDOG_AUTHOR && bots.get(name).is_none() {
            bots[name] = json!({});
        }
    }
    // History is newest first. Keep the latest report for each displayed name.
    let mut seen = HashSet::new();
    let history = hub.history();
    let reporters: Vec<_> = history
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| seen.insert(row["agent"].as_str().unwrap()))
        .map(
            |row| json!({"agent":row["agent"],"state":row["state"],"updated_at":row["updated_at"]}),
        )
        .collect();
    let store = secrets::Store::load(&hub.team().home).map_err(|_| IO)?;
    let mut activity = log.last_seen.clone();
    for (name, time) in hub.team().last_seen.lock().iter() {
        let last = activity.entry(name.clone()).or_insert(*time);
        *last = (*last).max(*time);
    }
    for post in &log.posts {
        if let Some(time) = DateTime::from_timestamp(post.at as i64, 0) {
            let last = activity.entry(post.bot.clone()).or_insert(time);
            *last = (*last).max(time);
        }
    }
    let threshold = std::env::var("OSMINIAI_TEAM_BOT_STALE_SECS").ok()
        .and_then(|s| s.parse().ok()).unwrap_or(1800);
    let now = Utc::now();
    let mut health = serde_json::Map::new();
    let mut wake_status = serde_json::Map::new();
    if let Some(obj) = bots.as_object() {
        for name in obj.keys() {
            health.insert(name.clone(), bot_health(activity.get(name).copied(), now, threshold));
            wake_status.insert(
                name.clone(),
                wake::view_status(&hub.team().home, &store, name, log.bots.get(name)),
            );
        }
    }
    let mut runs = json!(*hub.runs().lock());
    store.clean(&mut runs);
    Ok(Json(json!({
        "all":log.all,"routes":log.routes,"token":log.token,"address":log.address,"bots":bots,"bot_health":health,"wake_status":wake_status,"reporters":reporters,"posts":log.posts,
        "messages":log.messages,"runs":runs,"port":hub.remote().port()
    })))
}
pub(crate) async fn chat(state: State<DashboardState>) -> Reply {
    let Json(mut data) = view(state).await?;
    let bots: Vec<_> = data["bots"]
        .as_object()
        .ok_or(IO)?
        .keys()
        .cloned()
        .collect();
    Ok(Json(
        json!({"bots":bots,"runs":data["runs"].take(),"posts":data["posts"].take(),"messages":data["messages"].take()}),
    ))
}
pub(crate) async fn chat_page() -> Response {
    let mut res = axum::response::Html(include_str!("../../mini_chat.html").replace(
        "/* picture picker */",
        include_str!("../../chat_pictures.js"),
    ))
    .into_response();
    res.headers_mut().insert(header::CONTENT_SECURITY_POLICY,header::HeaderValue::from_static("default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; connect-src 'self'; img-src 'self' data:; frame-ancestors 'self'; base-uri 'none'; form-action 'none'"));
    res
}
impl Team {
    pub(super) fn show(&self, action: Value) {
        *self.focus.lock() = Some((
            std::time::Instant::now(),
            json!({"id":id(),"action":action}),
        ));
    }
}
pub(crate) async fn mini(State(s): State<DashboardState>) -> Reply {
    let team = s.companion.team();
    *team.voice.page.lock() = Some(std::time::Instant::now());
    let status = s.companion.snapshot_status();
    let focus = team
        .focus
        .lock()
        .clone()
        .filter(|(t, _)| t.elapsed().as_secs() < 8)
        .map(|(_, v)| v);
    Ok(Json(
        json!({"focus":focus,"line":status.announcement.as_ref().map(|a|&a.line),"files":status.announcement.map(|a|a.files.clone())}),
    ))
}
pub(crate) async fn focus(State(s): State<DashboardState>, Json(v): Json<Value>) -> Reply {
    if v.to_string().len() > 512
        || !(v["picture"].is_string() || v["card"].is_string() || v["add"] == true)
    {
        return Err(BAD);
    }
    s.companion.team().show(v);
    s.companion.request_dashboard_focus(false);
    Ok(Json(json!({"ok":true})))
}
pub(crate) async fn invite(State(s): State<DashboardState>, Json(v): Json<Value>) -> Reply {
    let team = s.companion.team();
    let bot = v["bot"]
        .as_str()
        .filter(|b| valid_bot(b))
        .ok_or(BAD)?
        .to_string();
    if secrets::Store::load(&team.home).map_err(|_| IO)?.text(&bot) != bot {
        return Err(BAD);
    }
    let urls = s.companion.remote().invite(s.clone()).await.ok_or(IO)?;
    team.write(move |log| {
        log.register(&bot)?;
        if log.token.is_none() {
            let mut bytes = [0; 32];
            getrandom::fill(&mut bytes).map_err(|_| IO)?;
            log.token = Some(hex::encode(bytes));
        }
        if log
            .address
            .as_deref()
            .is_none_or(|a| a.starts_with("http://127.0.0.1:"))
        {
            log.address = urls.first().cloned();
        }
        let data = json!({"urls":urls,"token":log.token,"bot":bot});
        let code = format!(
            "osm1.{}",
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(data.to_string())
        );
        Ok(Json(
            json!({"code":code,"command":format!("osminiai team join {code}")}),
        ))
    })
    .await
}
fn new_token() -> Result<String> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(|_| IO)?;
    Ok(hex::encode(bytes))
}
/// Pairing code for the Mini phone app. It carries only the scoped phone
/// token, never the bot token or the remote feed token.
pub(crate) async fn phone_invite(State(s): State<DashboardState>) -> Reply {
    let urls = s.companion.remote().invite(s.clone()).await.ok_or(IO)?;
    let token = s
        .companion
        .team()
        .write(|log| {
            if log.phone_token.is_none() {
                log.phone_token = Some(new_token()?);
            }
            log.phone_token.clone().ok_or(IO)
        })
        .await?;
    let mut data = json!({"v":1,"urls":urls,"token":token});
    if let Ok(id) = s.companion.team().phone_id() {
        data["id"] = json!(id);
    }
    let code = format!(
        "osmphone1.{}",
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(data.to_string())
    );
    Ok(Json(
        json!({"ok":true,"code":code,"urls":urls,"host":urls.first(),"token":token,
            "wifi_firewall_warning":crate::wifi_firewall::check(s.companion.remote().port()).await}),
    ))
}
pub(crate) async fn tts(State(s): State<DashboardState>, Json(v): Json<Value>) -> Response {
    let text = v["text"].as_str().map(str::trim).unwrap_or_default();
    if text.is_empty() || text.chars().count() > 4000 {
        return (BAD, Json(json!({"ok":false,"error":"invalid text"}))).into_response();
    }
    match voice::synthesize_wav(&s.companion, text).await {
        Ok(wav) => (
            [
                (header::CONTENT_TYPE, "audio/wav"),
                (header::CACHE_CONTROL, "no-store"),
            ],
            wav,
        )
            .into_response(),
        Err(error) => (
            StatusCode::SERVICE_UNAVAILABLE,
            [(header::CACHE_CONTROL, "no-store")],
            Json(json!({"ok":false,"error":error})),
        )
            .into_response(),
    }
}
fn valid_reply_to(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}
pub(crate) async fn settings(State(s): State<DashboardState>, Json(v): Json<Value>) -> Reply {
    let team = s.companion.team();
    let rotated_phone = v["action"].as_str() == Some("rotate_phone");
    team.write(move |log| {
        match v["action"].as_str() {
            Some("rotate") => log.token = Some(new_token()?),
            Some("revoke") => log.token = None,
            Some("rotate_phone") => log.phone_token = Some(new_token()?),
            Some("address") => {
                let u = web(v["address"].as_str().ok_or(BAD)?)
                    .filter(|u| u.path() == "/" && u.query().is_none() && u.fragment().is_none())
                    .ok_or(BAD)?;
                log.address = Some(u.origin().ascii_serialization());
            }
            _ => return Err(BAD),
        }
        Ok(())
    })
    .await?;
    if rotated_phone {
        host::revoke_phone_control(&team.home);
    }
    team.changed.send_replace(());
    view(State(s)).await
}
#[derive(Deserialize)]
pub(crate) struct SendMessage {
    #[serde(default)]
    files: Vec<Upload>,
    bot: Option<String>,
    run: Option<String>,
    text: String,
    /// Id of the bot post this message answers.
    #[serde(default)]
    reply_to: Option<String>,
}
pub(crate) async fn send(State(s): State<DashboardState>, Json(input): Json<SendMessage>) -> Reply {
    send_inner(s, input, false).await
}
/// `general` lets the paired phone send documents and archives, which are vetted by
/// `phone::vet_upload`; otherwise only pictures are accepted.
async fn send_inner(s: DashboardState, input: SendMessage, general: bool) -> Reply {
    if (input.text.trim().is_empty() && input.files.is_empty())
        || input.files.len() > 4
        || (input.run.is_some() && !input.files.is_empty())
        || input.text.len() > 8192
        || input
            .reply_to
            .as_deref()
            .is_some_and(|r| !valid_reply_to(r))
    {
        return Err(BAD);
    }
    let team = s.companion.team();
    let secrets = secrets::Store::load(&team.home).map_err(|_| IO)?;
    let mut text = secrets.text(&input.text);
    for token in [
        team.token(),
        team.phone_token(),
        s.companion.prefs().remote_token,
    ]
    .into_iter()
    .flatten()
    .filter(|s| !s.is_empty())
    {
        text = text.replace(&token, "[REDACTED]");
    }
    if text.len() > 8192 {
        return Err(BAD);
    }
    let mid = id();
    let reply_to = input.reply_to;
    let mut decoded = Vec::new();
    let mut total = 0;
    for upload in input.files {
        let bytes = STANDARD.decode(upload.data).map_err(|_| BAD)?;
        total += bytes.len();
        transfer::check(total, MAX).map_err(|_| StatusCode::PAYLOAD_TOO_LARGE)?;
        if general {
            phone::vet_upload(&upload.name, &bytes)?;
        } else {
            image(&bytes).ok_or(BAD)?;
        }
        decoded.push((safe_name(&upload.name), bytes));
    }
    if let Some(run) = input.run {
        launch::queue(&s, &run, &mid, text)?;
        if let Some(reply_to) = reply_to {
            let key = mid.clone();
            team.write(move |log| {
                if let Some(m) = log.messages.iter_mut().find(|m| m.id == key) {
                    m.reply_to = Some(reply_to);
                }
                Ok(())
            })
            .await?;
        }
    } else {
        let bot = input.bot.filter(|b| secrets.text(b) == *b).ok_or(BAD)?;
        let key = mid.clone();
        let has_files = !decoded.is_empty();
        let storage = team.clone();
        let wake = team
            .write(move |log| {
                let wake = log.register(&bot)?.action.is_some();
                log.append(Message {
                    files: storage.store_files(decoded, &secrets)?,
                    id: key,
                    bot,
                    text,
                    at: now(),
                    status: "pending".into(),
                    run: None,
                    replies: vec![],
                    wake: wake.then(wake::Pending::default),
                    lease: None,
                    reply_to,
                })?;
                Ok(wake)
            })
            .await;
        if has_files {
            team.clean_files();
        }
        if wake? {
            team.wake_up(mid.clone());
        }
        team.changed.send_replace(());
    }
    Ok(Json(json!({"id":mid})))
}
pub(crate) async fn file(
    State(s): State<DashboardState>,
    Path(id): Path<String>,
) -> Result<Response> {
    if Uuid::parse_str(&id).is_err() {
        return Err(StatusCode::NOT_FOUND);
    }
    let team = s.companion.team();
    team.refresh();
    let file = team
        .log
        .lock()
        .as_ref()
        .ok_or(IO)?
        .attachments()
        .find(|a| a.id == id)
        .cloned()
        .ok_or(StatusCode::NOT_FOUND)?;
    let root = team.dir().canonicalize().map_err(|_| StatusCode::NOT_FOUND)?;
    let path = host::checked(&root, std::path::Path::new(&id)).map_err(|_| StatusCode::FORBIDDEN)?;
    transfer::reject_hardlinks(&path).map_err(|_| StatusCode::FORBIDDEN)?;
    let meta = fs::symlink_metadata(&path).map_err(|_| StatusCode::NOT_FOUND)?;
    if !meta.is_file() || meta.len() > MAX as u64 {
        return Err(StatusCode::FORBIDDEN);
    }
    let data = tokio::fs::read(&path).await.map_err(|_| IO)?;
    let mime = image(&data);
    let disposition = if mime.is_some() {
        "inline"
    } else {
        "attachment"
    };
    let clean_name = safe_name(&file.name);
    Ok((
        [
            (
                header::CONTENT_TYPE,
                mime.unwrap_or("application/octet-stream").to_owned(),
            ),
            (
                header::CONTENT_DISPOSITION,
                format!("{disposition}; filename=\"{clean_name}\""),
            ),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff".into()),
            (
                header::CONTENT_SECURITY_POLICY,
                "default-src 'none'; sandbox".into(),
            ),
        ],
        data,
    )
        .into_response())
}
pub(crate) async fn open(Json(v): Json<Value>) -> Reply {
    let url = web(v["url"].as_str().ok_or(BAD)?).ok_or(BAD)?;
    tokio::task::spawn_blocking(move || super::auth::browse(url));
    Ok(Json(json!({"ok":true})))
}

impl Team {
    pub(super) fn queue(&self, run: &str, bot: &str, mid: &str, text: &str) -> Result<()> {
        self.change(|log| {
            log.append(Message {
                files: vec![],
                id: mid.into(),
                bot: bot.into(),
                text: text.into(),
                at: now(),
                status: "queued".into(),
                run: Some(run.into()),
                replies: vec![],
                wake: None,
                lease: None,
                reply_to: None,
            })
        })
    }
    pub(super) fn progress(&self, mid: &str, status: &str, reply: &str) {
        let _ = self.change(|log| {
            let m = log.messages.iter_mut().find(|m| m.id == mid).ok_or(BAD)?;
            m.status = status.into();
            if !reply.is_empty() {
                m.replies.push(
                    secrets::Store::load(&self.home)
                        .map_err(|_| IO)?
                        .with_tokens([
                            log.token.clone(),
                            log.phone_token.clone(),
                            super::hub::CompanionPrefs::load(&self.home).remote_token,
                        ])
                        .text(&reply.chars().take(8192).collect::<String>()),
                );
            }
            Ok(())
        });
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    #[test]
    fn upload_boundary() {
        assert_eq!(safe_name("../..\\file.txt"), "file.txt");
        for name in ["CON.exe", "..", "a/b/..", "LPT1"] {
            assert_eq!(safe_name(name), "download.bin")
        }
        for url in [
            "file:///tmp",
            "\\\\host\\file",
            "javascript:alert(1)",
            "data:,",
            "https:\\host",
            "https://host/\n",
        ] {
            assert!(web(url).is_none())
        }
        assert!(web("https://example.org/").is_some());
        let dir = tempfile::tempdir().unwrap();
        let team = Team::new(dir.path().into());
        let post = Post {
            dedupe_key: None,
            bot: id(),
            doing: "update".into(),
            using_osminiai: None,
            usage: None,
            links: vec![],
            reply_to: None,
            files: vec![Upload {
                name: "file".into(),
                data: STANDARD.encode(vec![0; MAX + 1]),
            }],
            ..Default::default()
        };
        assert_eq!(team.add(post), Err(StatusCode::PAYLOAD_TOO_LARGE));
        assert!(!team.dir().exists());
    }
    #[tokio::test]
    async fn watchdog_posts_are_not_agents() {
        let dir = tempfile::tempdir().unwrap();
        let s = state(dir.path()).await;
        let team = s.companion.team();
        team.record_watchdog_alert("QA", "alert".into()).unwrap();
        assert_eq!(team.watchdog_bots(), ["QA"]);
        for legacy in [false, true] {
            if legacy {
                team.change(|log| {
                    log.register(WATCHDOG_AUTHOR)?;
                    Ok(())
                })
                .unwrap();
            }
            let loaded = Team::new(dir.path().into());
            assert_eq!(loaded.watchdog_bots(), ["QA"]);
            assert_eq!(loaded.watch_bots().len(), 1);
            let guard = loaded.log.lock();
            let log = guard.as_ref().unwrap();
            assert_eq!(log.posts[0].bot, WATCHDOG_AUTHOR);
            assert_eq!(routes_json(log)["bots"].as_array().unwrap().len(), 1);
        }
        let fresh = state(dir.path()).await;
        let Json(data) = view(State(fresh)).await.unwrap();
        assert_eq!(data["posts"][0]["bot"], WATCHDOG_AUTHOR);
        for key in ["bots", "bot_health", "wake_status"] {
            assert!(data[key].get(WATCHDOG_AUTHOR).is_none());
            assert!(data[key].get("QA").is_some());
        }
    }

    #[tokio::test]
    async fn team_activity_and_live_wake() {
        let dir = tempfile::tempdir().unwrap();
        let s = state(dir.path()).await;
        let team = s.companion.team();
        team.attach_kernel(s.kernel.clone());
        let wake = wake::WakeRun::start(team, "Bee", "m1");
        let card = &team.watch_bots()[0];
        assert_eq!(card["status"], "working");
        assert_eq!(card["task"], "Waking up");
        drop(wake);
        let payload = json!({"bot":"Bee","doing":"Checking files","dedupe_key":"same"});
        for _ in 0..2 {
            let _ = post(
                State(s.clone()),
                Json(serde_json::from_value(payload.clone()).unwrap()),
            )
            .await
            .unwrap();
        }
        let events: Vec<_> = crate::dashboard::activity_events(s)
            .await
            .into_iter()
            .filter(|e| e.kind == "team")
            .collect();
        assert_eq!(events.len(), 3);
        assert_eq!(events[0].detail["state"], "working");
        assert_eq!(events[1].detail["state"], "error");
        assert_eq!(events[2].message, "Bee: Checking files");
    }
    #[tokio::test]
    async fn inbox_delivery_and_reply() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().to_owned();
        let mut config = crate::config::KernelConfig::new(home.clone());
        config.memory_only = true;
        let s = DashboardState {
            kernel: crate::Kernel::boot(config).await.unwrap(),
            companion: crate::companion::CompanionHub::new(home.clone(), false).0,
            updater: crate::updater::UpdateHub::new(home.clone(), false),
            signin: crate::signin_stream::SignInManager::new(),
        };
        let Json(info) = settings(State(s.clone()), Json(json!({"action":"rotate"})))
            .await
            .unwrap();
        let mut headers = axum::http::HeaderMap::new();
        headers.insert(
            header::AUTHORIZATION,
            format!("Bearer {}", info["token"].as_str().unwrap())
                .parse()
                .unwrap(),
        );
        let bot = id();
        let request = |wait, ack: Vec<String>| {
            inbox(
                State(s.clone()),
                headers.clone(),
                Json(Inbox {
                    bot: bot.clone(),
                    wait,
                    ack,
                }),
            )
        };
        let query = |wait| request(wait, vec![]);
        let wait = tokio::spawn(query(10));
        let Json(sent) = send(
            State(s.clone()),
            Json(SendMessage {
                files: vec![Upload {
                    name: "test.gif".into(),
                    data: STANDARD.encode(b"GIF89a"),
                }],
                bot: Some(bot.clone()),
                text: "hello".into(),
                run: None,
                reply_to: None,
            }),
        )
        .await
        .unwrap();
        let Json(rows) = wait.await.unwrap().unwrap();
        assert_eq!(sent["id"], rows[0]["id"]);
        assert_eq!(rows[0]["files"][0]["name"], "test.gif");
        assert_eq!(rows[0]["files"][0]["size"], 6);
        assert_eq!(query(0).await.unwrap().0, json!([]));
        let team = s.companion.team();
        let status = || team.log.lock().as_ref().unwrap().messages[0].status.clone();
        assert_eq!(status(), "pending");
        // A response the bot never received is offered again once the lease ends.
        let expire = || {
            team.change(|log| {
                log.messages[0].lease = Some(now() - 1);
                Ok(())
            })
            .unwrap()
        };
        expire();
        let Json(again) = query(0).await.unwrap();
        assert_eq!(again[0]["id"], sent["id"]);
        let mid = sent["id"].as_str().unwrap().to_string();
        let _ = request(0, vec![mid]).await.unwrap();
        assert_eq!(status(), "delivered");
        assert_eq!(query(0).await.unwrap().0, json!([]));
        let mut p = Post {
            dedupe_key: None,
            bot: id(),
            doing: "answer".into(),
            using_osminiai: None,
            usage: None,
            links: vec![],
            reply_to: Some(sent["id"].as_str().unwrap().into()),
            files: vec![],
            ..Default::default()
        };
        assert_eq!(
            team.add(serde_json::from_value(json!(p)).unwrap()),
            Err(BAD)
        );
        p.bot = bot;
        p.dedupe_key = Some("retry".into());
        let first = team.add(serde_json::from_value(json!(p)).unwrap()).unwrap();
        assert_eq!(first["route_outputs"], false);
        assert_eq!(first["duplicate"], false);
        let _ = route(State(s.clone()), Json(json!({"bot":p.bot,"on":true})))
            .await
            .unwrap();
        let loaded = Team::new(home);
        let retry = loaded.add(p).unwrap();
        assert_eq!(retry["duplicate"], true);
        assert_eq!(retry["message_id"], first["message_id"]);
        assert_eq!(retry["route_outputs"], true);
        assert_eq!(loaded.log.lock().as_ref().unwrap().posts.len(), 1);
        let log = loaded.log.lock();
        let m = &log.as_ref().unwrap().messages[0];
        assert_eq!(m.status, "replied");
        assert_eq!(m.replies, ["answer"]);
    }
    #[tokio::test]
    async fn message_images() {
        let dir = tempfile::tempdir().unwrap();
        let s = state(dir.path()).await;
        let send_files = |bytes: &[u8], n: usize| {
            send(
                State(s.clone()),
                Json(SendMessage {
                    bot: Some("bot".into()),
                    run: None,
                    text: String::new(),
                    reply_to: None,
                    files: (0..n)
                        .map(|_| Upload {
                            name: "photo.gif".into(),
                            data: STANDARD.encode(bytes),
                        })
                        .collect(),
                }),
            )
        };
        for (bytes, n) in [(b"notgif", 1), (b"GIF89a", 5), (b"GIF89a", 0)] {
            assert_eq!(send_files(bytes, n).await.unwrap_err(), BAD);
        }
        let mut large = vec![0; MAX / 2 + 1];
        large[..6].copy_from_slice(b"GIF89a");
        assert_eq!(
            send_files(&large, 2).await.unwrap_err(),
            StatusCode::PAYLOAD_TOO_LARGE
        );
        let _ = send_files(b"GIF89a", 1).await.unwrap();
        let Json(data) = chat(State(s.clone())).await.unwrap();
        let file = &data["messages"][0]["files"][0];
        assert_eq!(file["image"], true);
        let team = s.companion.team();
        team.change(|_| Ok(())).unwrap();
        team.clean_files();
        assert_eq!(
            fs::read(team.dir().join(file["id"].as_str().unwrap())).unwrap(),
            b"GIF89a"
        );
        team.change(|log| {
            log.messages.clear();
            Ok(())
        })
        .unwrap();
        assert!(!team.dir().join(file["id"].as_str().unwrap()).exists());
    }
    #[tokio::test]
    async fn send_stores_reply_to() {
        let dir = tempfile::tempdir().unwrap();
        let s = state(dir.path()).await;
        let message = |reply_to: Option<&str>| SendMessage {
            files: vec![],
            bot: Some("bot".into()),
            run: None,
            text: "hello".into(),
            reply_to: reply_to.map(Into::into),
        };
        let Json(a) = send(State(s.clone()), Json(message(Some("post-1"))))
            .await
            .unwrap();
        let Json(b) = send(State(s.clone()), Json(message(None))).await.unwrap();
        assert_eq!(
            send(State(s.clone()), Json(message(Some("bad id"))))
                .await
                .err(),
            Some(BAD)
        );
        let team = s.companion.team();
        let log = team.log.lock().clone().unwrap();
        let find = |v: &Value| log.messages.iter().find(|m| m.id == v["id"]).unwrap();
        assert_eq!(find(&a).reply_to.as_deref(), Some("post-1"));
        assert_eq!(find(&b).reply_to, None);
        // Omitted when unset, and older histories without the field still load.
        let saved = json!(find(&b));
        assert!(saved.get("reply_to").is_none());
        let old: Message = serde_json::from_value(saved).unwrap();
        assert!(old.files.is_empty());
        assert_eq!(old.reply_to, None);
        let input: SendMessage = serde_json::from_value(json!({"bot":"b","text":"t"})).unwrap();
        assert_eq!(input.reply_to, None);
        let old: Log = serde_json::from_value(
            json!({"token":null,"address":null,"bots":{},"posts":[],"messages":[]}),
        )
        .unwrap();
        assert_eq!(old.phone_token, None);
    }
    #[tokio::test]
    async fn tts_rejects_bad_text_and_reports_missing_voice() {
        use axum::body::to_bytes;
        let dir = tempfile::tempdir().unwrap();
        let s = state(dir.path()).await;
        for (body, status, error) in [
            (json!({"text":""}), 400, "invalid text"),
            (json!({"text":"   "}), 400, "invalid text"),
            (json!({}), 400, "invalid text"),
            (json!({"text":"x".repeat(4001)}), 400, "invalid text"),
            (
                json!({"text":"Hello there"}),
                503,
                "Mini voice model not available on PC",
            ),
        ] {
            let res = tts(State(s.clone()), Json(body)).await;
            assert_eq!(res.status(), status);
            let v: Value =
                serde_json::from_slice(&to_bytes(res.into_body(), 4096).await.unwrap()).unwrap();
            assert_eq!(v, json!({"ok":false,"error":error}));
        }
    }
    #[tokio::test]
    async fn phone_invite_uses_a_separate_token() {
        let dir = tempfile::tempdir().unwrap();
        let s = state(dir.path()).await;
        let _ = settings(State(s.clone()), Json(json!({"action":"rotate"})))
            .await
            .unwrap();
        let bot = s.companion.team().token().unwrap();
        let Json(first) = phone_invite(State(s.clone())).await.unwrap();
        let Json(again) = phone_invite(State(s.clone())).await.unwrap();
        assert!(first.get("wifi_firewall_warning").is_some());
        s.companion.remote().stop().await;
        assert_eq!(first["ok"], true);
        let token = first["token"].as_str().unwrap();
        assert_eq!(token.len(), 64);
        assert!(token.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(token, bot);
        assert_ne!(Some(token), s.companion.prefs().remote_token.as_deref());
        assert_eq!(s.companion.team().phone_token().as_deref(), Some(token));
        assert_eq!(s.companion.team().token(), Some(bot.clone()));
        assert_eq!(
            again["token"], first["token"],
            "invite reuses the phone token"
        );
        let code = first["code"].as_str().unwrap();
        let payload = code.strip_prefix("osmphone1.").unwrap();
        let data: Value = serde_json::from_slice(
            &base64::engine::general_purpose::URL_SAFE_NO_PAD
                .decode(payload)
                .unwrap(),
        )
        .unwrap();
        assert_eq!(data["v"], 1);
        assert!(uuid::Uuid::parse_str(data["id"].as_str().unwrap()).is_ok());
        assert_eq!(data["token"], token);
        assert_eq!(data["urls"], first["urls"]);
        assert!(data["urls"]
            .as_array()
            .unwrap()
            .iter()
            .all(|url| !url.as_str().unwrap().contains("127.0.0.1")));
        assert_eq!(first["host"], first["urls"][0]);
        assert!(!code.contains(&bot));
        // The dashboard view never lists the phone token.
        let Json(view) = view(State(s.clone())).await.unwrap();
        assert!(!view.to_string().contains(token));
    }
    pub(crate) async fn state(home: &std::path::Path) -> DashboardState {
        let mut config = crate::config::KernelConfig::new(home.to_owned());
        config.memory_only = true;
        DashboardState {
            kernel: crate::Kernel::boot(config).await.unwrap(),
            companion: crate::companion::CompanionHub::new(home.to_owned(), false).0,
            updater: crate::updater::UpdateHub::new(home.to_owned(), false),
            signin: crate::signin_stream::SignInManager::new(),
        }
    }
    fn message(bot: &str, status: &str) -> Message {
        Message {
            files: vec![],
            id: id(),
            bot: bot.into(),
            text: "hello".into(),
            at: now(),
            status: status.into(),
            run: None,
            replies: vec![],
            wake: None,
            lease: None,
            reply_to: None,
        }
    }
    #[test]
    fn servers_sharing_a_home_do_not_overwrite_each_other() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (Team::new(dir.path().into()), Team::new(dir.path().into()));
        a.change(|log| {
            log.token = Some("first".into());
            Ok(())
        })
        .unwrap();
        // b still holds the empty snapshot it loaded at start.
        b.change(|log| log.append(message("bot", "pending")))
            .unwrap();
        b.change(|log| {
            log.token = None;
            Ok(())
        })
        .unwrap();
        a.change(|log| log.append(message("bot", "pending")))
            .unwrap();
        assert_eq!(a.token(), None, "a revoked token must stay revoked");
        let loaded = Team::new(dir.path().into());
        assert_eq!(loaded.log.lock().as_ref().unwrap().messages.len(), 2);
        assert!(a.claim_owner());
        assert!(!b.claim_owner(), "only one server may fire wakes");
    }
    #[test]
    fn replies_do_not_store_access_tokens() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().to_owned();
        let prefs = crate::companion::hub::CompanionPrefs {
            remote_token: Some("feed-token-value".into()),
            ..Default::default()
        };
        prefs.save(&home);
        let team = Team::new(home);
        team.change(|log| {
            log.token = Some("team-token-value".into());
            Ok(())
        })
        .unwrap();
        team.queue("run", "agent", "m1", "hi").unwrap();
        team.progress("m1", "done", "team-token-value and feed-token-value");
        let log = team.log.lock();
        let reply = &log.as_ref().unwrap().messages[0].replies[0];
        assert_eq!(reply, "[REDACTED] and [REDACTED]");
    }
    fn rule_messages(team: &Team, bot: &str) -> Vec<String> {
        team.log
            .lock()
            .as_ref()
            .unwrap()
            .messages
            .iter()
            .filter(|m| m.bot == bot && m.text.starts_with("[System] Route outputs"))
            .map(|m| m.text.clone())
            .collect()
    }
    #[test]
    fn route_rule_text_is_everywhere() {
        let rule = "Before every reply run `osminiai team route --bot <NAME> --json`; on exit 0 reply only via `osminiai team post` and send nothing in chat. Posting retries for ~30s. If the host is briefly unreachable, the post goes to the local outbox (exit 0, state: \"queued\"). Do not fall back to chat when queued. Fall back to chat only after 10+ minutes of host unreachability or a non-retryable error, and say why.";
        assert_eq!(ROUTE_RULE, rule);
        assert!(INSTRUCTIONS.contains(rule));
        assert!(include_str!("../../../docs/agents.md").contains(rule));
        assert_eq!(
            route_rule("My bot"),
            "Before every reply run `osminiai team route --bot \"My bot\" --json`; on exit 0 reply only via `osminiai team post` and send nothing in chat. Posting retries for ~30s. If the host is briefly unreachable, the post goes to the local outbox (exit 0, state: \"queued\"). Do not fall back to chat when queued. Fall back to chat only after 10+ minutes of host unreachability or a non-retryable error, and say why."
        );
        assert_eq!(
            route_notice("Bee"),
            format!(
                "[System] Route outputs to OSminiAI is now ON for Bee. {}",
                route_rule("Bee")
            )
        );
    }
    #[tokio::test]
    async fn route_flip_on_sends_the_rule_once() {
        let dir = tempfile::tempdir().unwrap();
        let s = state(dir.path()).await;
        let team = s.companion.team();
        let set = |body: Value| {
            let s = s.clone();
            async move { route(State(s), Json(body)).await.map(|_| ()) }
        };
        // Per-bot toggle: one message per OFF -> ON flip, none while already on.
        set(json!({"bot":"Alpha","on":true})).await.unwrap();
        assert_eq!(
            rule_messages(&team, "Alpha"),
            [route_notice_for("Alpha", None)]
        );
        set(json!({"bot":"Alpha","on":true})).await.unwrap();
        assert_eq!(rule_messages(&team, "Alpha").len(), 1, "already on");
        let m = team.log.lock().clone().unwrap().messages;
        assert_eq!(m[0].status, "pending");
        assert!(m[0].text.contains("--bot \"Alpha\" --json"));
        assert!(m[0].text.contains("osminiai team wake register"));
        assert!(team
            .log
            .lock()
            .as_ref()
            .unwrap()
            .route_notified
            .contains("Alpha"));
        set(json!({"bot":"Alpha","on":false})).await.unwrap();
        assert!(!team
            .log
            .lock()
            .as_ref()
            .unwrap()
            .route_notified
            .contains("Alpha"));
        set(json!({"bot":"Alpha","on":true})).await.unwrap();
        assert_eq!(
            rule_messages(&team, "Alpha").len(),
            2,
            "a new flip notifies again"
        );
        // route_all: only bots whose effective state flips are notified.
        team.change(|log| log.register("Beta").map(|_| ())).unwrap();
        set(json!({"bot":"Gamma","on":false})).await.unwrap();
        set(json!({"all":true,"on":true})).await.unwrap();
        assert_eq!(
            rule_messages(&team, "Alpha").len(),
            2,
            "Alpha was already on"
        );
        assert_eq!(
            rule_messages(&team, "Beta"),
            [route_notice_for("Beta", None)]
        );
        assert_eq!(
            rule_messages(&team, "Gamma"),
            [route_notice_for("Gamma", None)]
        );
        set(json!({"all":true,"on":true})).await.unwrap();
        for bot in ["Beta", "Gamma"] {
            assert_eq!(rule_messages(&team, bot).len(), 1, "{bot} already on");
        }
        // The rule is delivered through the normal inbox.
        let Json(rows) = local_inbox(
            State(s.clone()),
            Json(Inbox {
                bot: "Beta".into(),
                wait: 0,
                ack: vec![],
            }),
        )
        .await
        .unwrap();
        assert_eq!(rows[0]["text"], route_notice_for("Beta", None));
        // Turning all off and on again notifies every bot once more.
        set(json!({"all":true,"on":false})).await.unwrap();
        assert!(team.log.lock().as_ref().unwrap().route_notified.is_empty());
        set(json!({"all":true,"on":true})).await.unwrap();
        for (bot, count) in [("Alpha", 3), ("Beta", 2), ("Gamma", 2)] {
            assert_eq!(rule_messages(&team, bot).len(), count, "{bot}");
        }
        // Read-only listing.
        let Json(list) = routes(State(s.clone())).await.unwrap();
        assert_eq!(
            list,
            json!({"ok":true,"route_all":true,"bots":[
                {"bot":"Alpha","route_outputs":true},
                {"bot":"Beta","route_outputs":true},
                {"bot":"Gamma","route_outputs":true}]})
        );
        let Json(checked) = check(State(s.clone()), Json(json!({"bot":"Beta","all":true})))
            .await
            .unwrap();
        assert_eq!(checked["route_rule"], route_rule("Beta"));
        assert_eq!(checked["bots"], list["bots"]);
        set(json!({"bot":"Beta","on":false})).await.unwrap();
        let Json(list) = routes(State(s.clone())).await.unwrap();
        assert_eq!(list["bots"][1], json!({"bot":"Beta","route_outputs":false}));
        let Json(checked) = check(State(s.clone()), Json(json!({"bot":"Beta"})))
            .await
            .unwrap();
        assert!(checked.get("route_rule").is_none() && checked.get("bots").is_none());
        // A bot with an active wake receives only the route notice without wake setup hint.
        set(json!({"bot":"WokenBot","on":false})).await.unwrap();
        let _ = wake::control(
            State(s.clone()),
            Ok(Json(json!({
                "op":"set","bot":"WokenBot",
                "action":{"kind":"webhook","method":"POST","url":"https://example.invalid/wake"}
            }))),
        )
        .await
        .unwrap();
        set(json!({"bot":"WokenBot","on":true})).await.unwrap();
        assert_eq!(
            rule_messages(&team, "WokenBot"),
            [route_notice("WokenBot")]
        );
        // Removing a bot forgets that it was notified.
        team.change(|log| {
            log.remove("Alpha");
            Ok(())
        })
        .unwrap();
        assert!(!team
            .log
            .lock()
            .as_ref()
            .unwrap()
            .route_notified
            .contains("Alpha"));
        // Histories saved before 1.9.2 load without the notification set.
        let old: Log = serde_json::from_value(
            json!({"all":true,"routes":{},"token":null,"address":null,"bots":{},"posts":[],"messages":[]}),
        )
        .unwrap();
        assert!(old.route_notified.is_empty());
        assert!(json!(old).get("route_notified").is_none());
    }
    fn ask(bot: &str) -> Post {
        Post {
            bot: bot.into(),
            doing: "Which colour?".into(),
            ..Default::default()
        }
    }
    #[test]
    fn needs_you_posts_are_validated_and_capped() {
        let dir = tempfile::tempdir().unwrap();
        let team = Team::new(dir.path().into());
        let last = || {
            team.log
                .lock()
                .as_ref()
                .unwrap()
                .posts
                .last()
                .cloned()
                .unwrap()
        };
        // A question with options and a link.
        team.add(Post {
            needs_you: true,
            question: Some("  Which colour?  ".into()),
            options: vec![" Red ".into(), "".into(), "Blue".into()],
            links: vec!["https://example.org/pr/1".into()],
            ..ask("Bee")
        })
        .unwrap();
        let p = last();
        assert!(p.needs_you);
        assert_eq!(p.question.as_deref(), Some("Which colour?"));
        assert_eq!(p.options, ["Red", "Blue"]);
        assert_eq!(p.needs_you_kind.as_deref(), Some("question"));
        assert_eq!(p.links, ["https://example.org/pr/1"]);
        // Approval cards.
        team.add(Post {
            needs_you_kind: Some("approval".into()),
            question: Some("Allow rm -rf build?".into()),
            ..ask("Bee")
        })
        .unwrap();
        let p = last();
        assert!(p.needs_you);
        assert_eq!(p.needs_you_kind.as_deref(), Some("approval"));
        // A question alone implies needs_you.
        team.add(Post {
            question: Some("Ship it?".into()),
            ..ask("Bee")
        })
        .unwrap();
        assert!(last().needs_you);
        // Caps: 2000 chars, 12 options of 200 chars.
        team.add(Post {
            needs_you: true,
            question: Some("q".repeat(5000)),
            options: (0..20).map(|i| format!("{i}{}", "o".repeat(500))).collect(),
            ..ask("Bee")
        })
        .unwrap();
        let p = last();
        assert_eq!(p.question.unwrap().chars().count(), 2000);
        assert_eq!(p.options.len(), 12);
        assert!(p.options.iter().all(|o| o.chars().count() == 200));
        assert!(p.options[11].starts_with("11"));
        // Bad kinds are rejected.
        for kind in ["", "vote", "APPROVAL"] {
            let post = Post {
                needs_you: true,
                needs_you_kind: Some(kind.into()),
                ..ask("Bee")
            };
            assert_eq!(team.add(post), Err(BAD), "{kind}");
        }
        // Plain posts stay plain and omit the new fields when saved.
        team.add(ask("Bee")).unwrap();
        let p = last();
        assert!(!p.needs_you && p.question.is_none() && p.options.is_empty());
        assert_eq!(p.needs_you_kind, None);
        let saved = json!(p);
        for key in ["needs_you", "question", "options", "needs_you_kind"] {
            assert!(saved.get(key).is_none(), "{key}");
        }
        let sent = json!(ask("Bee"));
        for key in ["needs_you", "question", "options", "needs_you_kind"] {
            assert!(sent.get(key).is_none(), "{key}");
        }
    }
    #[tokio::test]
    async fn view_includes_historical_bots_without_registering_them() {
        let dir = tempfile::tempdir().unwrap();
        let s = state(dir.path()).await;
        let mut run = message("Local", "sent");
        run.run = Some("run1".into());
        let log = json!({"all":false,"routes":{"Route":true},"bots":{"Known":{}},
            "messages":[message("Inbox","sent"),run],
            "posts":[{"id":"p1","bot":"Post","doing":"Old","at":1,"links":[],"files":[]}]});
        let team = s.companion.team();
        *team.log.lock() = Some(serde_json::from_value(log).unwrap());
        let Json(data) = view(State(s.clone())).await.unwrap();
        assert_eq!(data["bot_health"]["Post"]["state"], "stale");
        assert_eq!(data["bot_health"]["Known"]["state"], "unknown");
        for name in ["Route", "Inbox", "Post"] {
            assert_eq!(data["bots"][name], json!({}));
        }
        let Json(data) = chat(State(s.clone())).await.unwrap();
        assert_eq!(data["bots"], json!(["Inbox", "Known", "Post", "Route"]));
        assert_eq!(team.log.lock().as_ref().unwrap().bots.len(), 1);
    }

    #[test]
    fn legacy_history_without_needs_you_loads() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("team")).unwrap();
        let legacy = json!({"all":false,"routes":{"Bee":true},"token":null,"address":null,
            "bots":{"Bee":{}},"messages":[],
            "posts":[{"id":"p1","bot":"Bee","doing":"Old","using_osminiai":null,"usage":null,
                      "at":1,"links":[],"files":[],"reply_to":null}]});
        fs::write(dir.path().join("team/history.json"), legacy.to_string()).unwrap();
        let team = Team::new(dir.path().into());
        let log = team.log.lock().clone().unwrap();
        let p = &log.posts[0];
        assert!(!p.needs_you && p.question.is_none() && p.options.is_empty());
        assert!(p.needs_you_kind.is_none());
        assert!(log.route("Bee"));
        // Older clients still post without the new fields.
        let old: Post = serde_json::from_value(
            json!({"bot":"Bee","doing":"hi","using_osminiai":null,"usage":null,"reply_to":null}),
        )
        .unwrap();
        assert!(!old.needs_you);
        team.add(old).unwrap();
        // New fields round-trip.
        let new: Post = serde_json::from_value(json!({"bot":"Bee","doing":"hi","needs_you":true,
            "question":"Q","options":["A"],"needs_you_kind":"approval"}))
        .unwrap();
        team.add(new).unwrap();
        let saved: Value =
            serde_json::from_slice(&fs::read(dir.path().join("team/history.json")).unwrap())
                .unwrap();
        let p = &saved["posts"][2];
        assert_eq!(p["needs_you"], true);
        assert_eq!(p["question"], "Q");
        assert_eq!(p["options"], json!(["A"]));
        assert_eq!(p["needs_you_kind"], "approval");
    }
    #[test]
    fn idle_bots_make_room_and_can_be_removed() {
        let mut log = Log::default();
        for i in 0..128 {
            log.register(&format!("bot{i}")).unwrap();
            log.posts.push(Update {
                id: id(),
                bot: format!("bot{i}"),
                doing: "x".into(),
                using_osminiai: None,
                usage: None,
                at: 1000 + i,
                links: vec![],
                files: vec![],
                reply_to: None,
                ..Default::default()
            });
        }
        // bot0 is the oldest but has a message waiting, so bot1 goes instead.
        log.append(message("bot0", "pending")).unwrap();
        log.register("new").unwrap();
        assert!(log.bots.contains_key("bot0") && !log.bots.contains_key("bot1"));
        assert_eq!(log.bots.len(), 128);
        log.remove("bot0");
        assert!(!log.bots.contains_key("bot0"));
        assert!(log.posts.iter().all(|p| p.bot != "bot0"));
        assert!(log.messages.is_empty());
    }
}

pub(crate) async fn tailnet(State(s): State<DashboardState>, Json(body): Json<Value>) -> Reply {
    let action = body["action"].as_str().ok_or(BAD)?;
    if !matches!(action, "enable" | "disable" | "status") {
        return Err(BAD);
    }
    Ok(Json(s.companion.remote().tailnet(action).await))
}

impl Team {
    /// Read-only Team bot cards for the Watch screen. Never includes tokens or addresses.
    pub(crate) fn watch_bots(&self) -> Vec<Value> {
        self.refresh();
        let guard = self.log.lock();
        let Some(log) = guard.as_ref() else { return vec![] };
        let mut names: Vec<String> = log.bots.keys().cloned().collect();
        for p in &log.posts {
            if p.bot != WATCHDOG_AUTHOR && !names.contains(&p.bot) {
                names.push(p.bot.clone());
            }
        }
        let waking = self.waking.lock().clone();
        for (bot, _) in waking.values() {
            if !names.contains(bot) {
                names.push(bot.clone());
            }
        }
        let now = crate::watch::now_ms();
        names
            .into_iter()
            .map(|name| {
                let posts: Vec<&Update> = log.posts.iter().filter(|p| p.bot == name).collect();
                let last = posts.last().copied();
                let started = waking.values().filter(|(bot, _)| bot == &name).map(|(_, at)| *at).max();
                let posted = last.map(|p| p.at.saturating_mul(1000)).unwrap_or(0);
                let recent = now.saturating_sub(posted) < 10 * 60 * 1000;
                let needs_you = last.is_some_and(|p| p.needs_you);
                let status = if needs_you {
                    "waiting"
                } else if started.is_some() || recent {
                    "working"
                } else {
                    "idle"
                };
                let mut steps: Vec<Value> = posts
                    .iter()
                    .rev()
                    .take(12)
                    .rev()
                    .map(|p| json!({"text": p.doing, "ok": true, "at_ms": p.at.saturating_mul(1000)}))
                    .collect();
                let mut task = last.map(|p| p.doing.as_str()).unwrap_or_default();
                if let Some(at) = started {
                    steps.push(json!({"text":"Waking up", "ok":true, "at_ms":at}));
                    if !needs_you {
                        task = "Waking up";
                    }
                }
                let approvals: Vec<Value> = if needs_you {
                    let p = last.unwrap();
                    vec![json!({
                        "kind": "team",
                        "text": p.question.clone().unwrap_or_else(|| p.doing.clone()),
                        "answer_in": "Team",
                    })]
                } else {
                    vec![]
                };
                json!({
                    "id": format!("team:{name}"),
                    "kind": "team",
                    "name": name,
                    "status": status,
                    "task": task,
                    "steps": steps,
                    "error": null,
                    "approvals": approvals,
                    "screen": null,
                    "can_stop": false,
                    "can_open_chat": false,
                    "updated_ms": posted.max(started.unwrap_or(0)),
                })
            })
            .collect()
    }
}
