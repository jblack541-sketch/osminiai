//! Only post and inbox are mounted on the remote listener. The dashboard owns
//! all mutations that can initiate work, including wake configuration.
mod client;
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
pub use client::{run, Action};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{collections::BTreeMap, fs, path::PathBuf, sync::Arc, time::Duration};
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
fn safe_name(raw: &str) -> String {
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

#[derive(Clone, Serialize, Deserialize)]
struct Attachment {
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
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Post {
    bot: String,
    doing: String,
    using_osminiai: Option<bool>,
    usage: Option<usage_log::Today>,
    #[serde(default)]
    links: Vec<String>,
    #[serde(default)]
    files: Vec<Upload>,
    reply_to: Option<String>,
}
#[derive(Clone, Serialize, Deserialize)]
struct Update {
    bot: String,
    doing: String,
    using_osminiai: Option<bool>,
    usage: Option<usage_log::Today>,
    at: u64,
    links: Vec<String>,
    files: Vec<Attachment>,
    reply_to: Option<String>,
}
#[derive(Clone, Serialize, Deserialize)]
struct Message {
    id: String,
    bot: String,
    text: String,
    at: u64,
    status: String,
    run: Option<String>,
    replies: Vec<String>,
    wake: Option<wake::Pending>,
}
impl Message {
    fn cancel_retry(&mut self) {
        if self.wake.as_ref().is_some_and(wake::Pending::retrying) {
            self.wake = None;
        }
    }
}
#[derive(Default, Clone, Serialize, Deserialize)]
struct Log {
    token: Option<String>,
    address: Option<String>,
    bots: BTreeMap<String, wake::Settings>,
    posts: Vec<Update>,
    messages: Vec<Message>,
}
impl Log {
    fn register(&mut self, bot: &str) -> Result<&mut wake::Settings> {
        if !valid_bot(bot) {
            return Err(BAD);
        }
        if self.bots.len() >= 128 && !self.bots.contains_key(bot) {
            return Err(StatusCode::INSUFFICIENT_STORAGE);
        }
        Ok(self.bots.entry(bot.into()).or_default())
    }
    fn append(&mut self, m: Message) -> Result<()> {
        if self.messages.len() >= HISTORY {
            let i = self
                .messages
                .iter()
                .position(|m| {
                    m.wake.is_none()
                        && !matches!(m.status.as_str(), "pending" | "queued" | "running")
                })
                .ok_or(StatusCode::INSUFFICIENT_STORAGE)?;
            self.messages.remove(i);
        }
        self.messages.push(m);
        Ok(())
    }
    fn attachments(&self) -> impl Iterator<Item = &Attachment> {
        self.posts.iter().flat_map(|p| &p.files)
    }
}
#[derive(Clone)]
pub(crate) struct Team {
    home: PathBuf,
    log: Arc<Mutex<Option<Log>>>,
    changed: watch::Sender<()>,
}
impl Team {
    pub(super) fn new(home: PathBuf) -> Self {
        let log = match fs::read(home.join("team/history.json")) {
            Ok(b) => serde_json::from_slice(&b).ok(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(Log::default()),
            _ => None,
        };
        Self {
            home,
            log: Arc::new(Mutex::new(log)),
            changed: watch::channel(()).0,
        }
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
    pub(super) fn token(&self) -> Option<String> {
        self.log.lock().as_ref()?.token.clone()
    }
    fn dir(&self) -> PathBuf {
        self.home.join("team")
    }
    // Serialize writers and publish only after the private atomic rename succeeds.
    fn change<T>(&self, f: impl FnOnce(&mut Log) -> Result<T>) -> Result<T> {
        let mut guard = self.log.lock();
        let mut log = guard.clone().ok_or(IO)?;
        fs::create_dir_all(&self.home).map_err(|_| IO)?;
        crate::adapters::login::private(&self.dir()).map_err(|_| IO)?;
        let value = f(&mut log)?;
        host::save(&self.dir().join("history.json"), &log).map_err(|_| IO)?;
        *guard = Some(log);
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
    fn clean_files(&self) {
        let guard = self.log.lock();
        let Some(log) = guard.as_ref() else { return };
        for entry in fs::read_dir(self.dir()).into_iter().flatten().flatten() {
            let name = entry.file_name();
            let s = name.to_string_lossy();
            if Uuid::parse_str(&s).is_ok() && !log.attachments().any(|a| a.id == s) {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
    fn add(&self, p: Post) -> Result<()> {
        if !valid_bot(&p.bot)
            || p.doing.trim().is_empty()
            || p.doing.len() > 8192
            || p.links.len() + p.files.len() > 12
            || p.links.iter().any(|l| web(l).is_none())
        {
            return Err(BAD);
        }
        let mut total = 0;
        let mut decoded = vec![];
        for upload in p.files {
            let data = STANDARD.decode(upload.data).map_err(|_| BAD)?;
            total += data.len();
            transfer::check(total, MAX).map_err(|_| StatusCode::PAYLOAD_TOO_LARGE)?;
            decoded.push((safe_name(&upload.name), data));
        }
        let store = secrets::Store::load(&self.home).map_err(|_| IO)?;
        let doing = store.text(&p.doing);
        if doing.len() > 8192 {
            return Err(BAD);
        }
        if store.text(&p.bot) != p.bot || p.links.iter().any(|l| store.text(l) != *l) {
            return Err(BAD);
        }
        let result = self.change(|log| {
            log.register(&p.bot)?;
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
            let mut files = vec![];
            for (name, data) in decoded {
                let file = Attachment {
                    id: id(),
                    name: safe_name(&store.text(&name)),
                    size: data.len(),
                    image: image(&data).is_some(),
                };
                fs::write(self.dir().join(&file.id), data).map_err(|_| IO)?;
                files.push(file);
            }
            log.posts.push(Update {
                bot: p.bot,
                doing,
                using_osminiai: p.using_osminiai,
                usage: p.usage,
                at: now(),
                links: p.links,
                files,
                reply_to: p.reply_to,
            });
            while log.posts.len() > 128
                || log.attachments().map(|a| a.size).sum::<usize>() > 8 * MAX
            {
                log.posts.remove(0);
            }
            Ok(())
        });
        self.clean_files();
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
    tokio::task::spawn_blocking(move || s.companion.team().add(p))
        .await
        .map_err(|_| IO)??;
    Ok(Json(json!({"ok":true})))
}
#[derive(Deserialize)]
pub(crate) struct Inbox {
    bot: String,
    #[serde(default)]
    wait: u64,
}
pub(crate) async fn inbox(
    State(s): State<DashboardState>,
    headers: axum::http::HeaderMap,
    Json(q): Json<Inbox>,
) -> Reply {
    if !valid_bot(&q.bot) {
        return Err(BAD);
    }
    let team = s.companion.team();
    let mut changed = team.changed.subscribe();
    let until = tokio::time::Instant::now() + Duration::from_secs(q.wait.min(120));
    loop {
        let bot = q.bot.clone();
        let pending = move |m: &Message| m.bot == bot && m.run.is_none() && m.status == "pending";
        if team
            .log
            .lock()
            .as_ref()
            .ok_or(IO)?
            .messages
            .iter()
            .any(&pending)
        {
            let rows = team
                .write(move |log| {
                    if !log.token.as_ref().is_some_and(|t| {
                        headers
                            .get(header::AUTHORIZATION)
                            .is_some_and(|h| h == format!("Bearer {t}").as_str())
                    }) {
                        return Err(StatusCode::UNAUTHORIZED);
                    }
                    let mut rows = vec![];
                    for m in &mut log.messages {
                        if pending(m) {
                            m.status = "delivered".into();
                            m.cancel_retry();
                            rows.push(json!({"id":m.id,"text":m.text,"at":m.at}));
                        }
                    }
                    Ok(rows)
                })
                .await?;
            return Ok(Json(json!(rows)));
        }
        if tokio::time::timeout_at(until, changed.changed())
            .await
            .is_err()
        {
            return Ok(Json(json!([])));
        }
    }
}
pub(crate) async fn view(State(s): State<DashboardState>) -> Reply {
    let hub = &s.companion;
    let log = hub.team().log.lock().clone().ok_or(IO)?;
    let mut runs = json!(*hub.runs().lock());
    secrets::Store::load(&hub.team().home)
        .map_err(|_| IO)?
        .clean(&mut runs);
    Ok(Json(json!({
        "token":log.token,"address":log.address,"bots":log.bots,"posts":log.posts,
        "messages":log.messages,"runs":runs,"port":hub.remote().port()
    })))
}
pub(crate) async fn settings(State(s): State<DashboardState>, Json(v): Json<Value>) -> Reply {
    let team = s.companion.team();
    team.write(move |log| {
        match v["action"].as_str() {
            Some("rotate") => {
                let mut bytes = [0; 32];
                getrandom::fill(&mut bytes).map_err(|_| IO)?;
                log.token = Some(hex::encode(bytes))
            }
            Some("revoke") => log.token = None,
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
    team.changed.send_replace(());
    view(State(s)).await
}
#[derive(Deserialize)]
pub(crate) struct SendMessage {
    bot: Option<String>,
    run: Option<String>,
    text: String,
}
pub(crate) async fn send(State(s): State<DashboardState>, Json(input): Json<SendMessage>) -> Reply {
    if input.text.trim().is_empty() || input.text.len() > 8192 {
        return Err(BAD);
    }
    let team = s.companion.team();
    let secrets = secrets::Store::load(&team.home).map_err(|_| IO)?;
    let mut text = secrets.text(&input.text);
    for token in [team.token(), s.companion.prefs().remote_token]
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
    if let Some(run) = input.run {
        launch::queue(&s, &run, &mid, text)?;
    } else {
        let bot = input.bot.filter(|b| secrets.text(b) == *b).ok_or(BAD)?;
        let key = mid.clone();
        let wake = team
            .write(move |log| {
                let wake = log.register(&bot)?.action.is_some();
                log.append(Message {
                    id: key,
                    bot,
                    text,
                    at: now(),
                    status: "pending".into(),
                    run: None,
                    replies: vec![],
                    wake: wake.then(wake::Pending::default),
                })?;
                Ok(wake)
            })
            .await?;
        if wake {
            team.dispatch(mid.clone());
        }
        team.changed.send_replace(());
    }
    Ok(Json(json!({"id":mid})))
}
pub(crate) async fn file(
    State(s): State<DashboardState>,
    Path(id): Path<String>,
) -> Result<Response> {
    let team = s.companion.team();
    let file = team
        .log
        .lock()
        .as_ref()
        .ok_or(IO)?
        .attachments()
        .find(|a| a.id == id)
        .cloned()
        .ok_or(StatusCode::NOT_FOUND)?;
    let data = tokio::fs::read(team.dir().join(id)).await.map_err(|_| IO)?;
    let mime = image(&data);
    let disposition = if mime.is_some() {
        "inline"
    } else {
        "attachment"
    };
    Ok((
        [
            (
                header::CONTENT_TYPE,
                mime.unwrap_or("application/octet-stream").to_owned(),
            ),
            (
                header::CONTENT_DISPOSITION,
                format!("{disposition}; filename=\"{}\"", file.name),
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
                id: mid.into(),
                bot: bot.into(),
                text: text.into(),
                at: now(),
                status: "queued".into(),
                run: Some(run.into()),
                replies: vec![],
                wake: None,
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
                        .text(&reply.chars().take(8192).collect::<String>()),
                );
            }
            Ok(())
        });
    }
}

#[cfg(test)]
mod tests {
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
        };
        assert_eq!(team.add(post), Err(StatusCode::PAYLOAD_TOO_LARGE));
        assert!(!team.dir().exists());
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
        let query = |wait| {
            inbox(
                State(s.clone()),
                headers.clone(),
                Json(Inbox {
                    bot: bot.clone(),
                    wait,
                }),
            )
        };
        let wait = tokio::spawn(query(10));
        let Json(sent) = send(
            State(s.clone()),
            Json(SendMessage {
                bot: Some(bot.clone()),
                text: "hello".into(),
                run: None,
            }),
        )
        .await
        .unwrap();
        let Json(rows) = wait.await.unwrap().unwrap();
        assert_eq!(sent["id"], rows[0]["id"]);
        assert_eq!(query(0).await.unwrap().0, json!([]));
        let mut p = Post {
            bot: id(),
            doing: "answer".into(),
            using_osminiai: None,
            usage: None,
            links: vec![],
            reply_to: Some(sent["id"].as_str().unwrap().into()),
            files: vec![],
        };
        let team = s.companion.team();
        assert_eq!(
            team.add(serde_json::from_value(json!(p)).unwrap()),
            Err(BAD)
        );
        p.bot = bot;
        team.add(p).unwrap();
        let loaded = Team::new(home);
        let log = loaded.log.lock();
        let m = &log.as_ref().unwrap().messages[0];
        assert_eq!(m.status, "replied");
        assert_eq!(m.replies, ["answer"]);
    }
}
