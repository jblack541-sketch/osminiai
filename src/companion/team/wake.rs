use super::*;
use ring::hmac;
use std::process::Stdio;
use tokio::io::AsyncWriteExt;

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub(super) enum Action {
    Command {
        argv: Vec<String>,
    },
    Webhook {
        url_secret: String,
        method: String,
        auth: Option<String>,
        secret: Option<String>,
        header: Option<String>,
    },
}
#[derive(Clone, Serialize, Deserialize, Default)]
pub(super) struct Settings {
    pub action: Option<Action>,
    last: Option<String>,
    at: Option<u64>,
}
#[derive(Clone, Serialize, Deserialize, Default)]
pub(super) struct Pending {
    attempt: u8,
    due: u64,
    claimed: bool,
}

impl Pending {
    pub(super) fn retrying(&self) -> bool {
        self.attempt > 0 && !self.claimed
    }
}
fn payload(team: &Team, bot: &str, mid: &str, text: &str) -> Option<Value> {
    let guard = team.log.lock();
    let log = guard.as_ref()?;
    let reply_url = log.address.as_ref().map(|a| format!("{a}/api/team/post"));
    let mut v = json!({"bot":bot,"text":text,"route_outputs":log.route(bot),"message_id":mid,"reply_url":reply_url});
    if log.route(bot) {
        v["route_rule"] = json!(super::route_rule(bot));
    }
    Some(v)
}
#[test]
fn webhook_route() {
    let dir = tempfile::tempdir().unwrap();
    let team = Team::new(dir.path().into());
    assert_eq!(
        payload(&team, "Bot", "id", "text").unwrap()["route_outputs"],
        false
    );
    assert!(payload(&team, "Bot", "id", "text").unwrap()["route_rule"].is_null());
    team.change(|log| {
        log.all = true;
        Ok(())
    })
    .unwrap();
    assert_eq!(
        payload(&team, "Bot", "id", "text").unwrap()["route_outputs"],
        true
    );
    assert_eq!(
        payload(&team, "Bot", "id", "text").unwrap()["route_rule"],
        super::route_rule("Bot")
    );
}
fn signature(secret: &str, data: &[u8]) -> String {
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes());
    format!("sha256={}", hex::encode(hmac::sign(&key, data)))
}
fn stripe(key: &str, t: u64, data: &[u8]) -> String {
    let mut bytes = format!("{t}.").into_bytes();
    bytes.extend_from_slice(data);
    format!("t={t},v1={}", &signature(key, &bytes)[7..])
}
fn secure(u: &reqwest::Url) -> bool {
    u.scheme() == "https"
        || match u.host_str() {
            Some("localhost" | "[::1]") => true,
            Some(ip) => ip
                .parse::<std::net::Ipv4Addr>()
                .is_ok_and(|i| i.is_loopback()),
            _ => false,
        }
}
fn endpoint(url: &str) -> Option<reqwest::Url> {
    web(url).filter(|u| u.fragment().is_none())
}
// The home may be a folder someone else supplied. A wake only runs when this
// user saved exactly the same action on this computer, recorded outside the home.
fn trust_file(home: &std::path::Path) -> Option<PathBuf> {
    let dir = if cfg!(test) {
        Some(home.join("trusted"))
    } else {
        super::super::discovery::user_dir()
    }?;
    let key = host::digest(home.canonicalize().ok()?.to_string_lossy().as_bytes());
    Some(dir.join("team-wake").join(format!("{key}.json")))
}
fn trusted(home: &std::path::Path) -> BTreeMap<String, String> {
    trust_file(home)
        .and_then(|p| fs::read(p).ok())
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}
fn trust(home: &std::path::Path, bot: &str, fingerprint: Option<String>) -> Result<()> {
    let path = trust_file(home).ok_or(IO)?;
    let mut map = trusted(home);
    match fingerprint {
        Some(f) => map.insert(bot.into(), f),
        None => map.remove(bot),
    };
    let dir = path.parent().unwrap();
    fs::create_dir_all(dir.parent().unwrap()).map_err(|_| IO)?;
    crate::adapters::login::private(dir).map_err(|_| IO)?;
    host::save(&path, &map).map_err(|_| IO)
}
// Names created by `set --url`. Older versions used the name without a suffix.
fn generated(name: &str, bot: &str) -> bool {
    name.strip_prefix(&format!("team-url-{}", host::digest(bot.as_bytes())))
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('-'))
}
fn retire(home: &std::path::Path, bot: &str, old: Option<&Action>, keep: Option<&Action>) {
    let auth = |a: Option<&Action>| match a {
        Some(Action::Webhook { secret, .. }) => secret.clone(),
        _ => None,
    };
    if let Some(name) = auth(old).filter(|n| {
        n.starts_with(&format!("team-auth-{}-", host::digest(bot.as_bytes())))
            && Some(n) != auth(keep).as_ref()
    }) {
        let _ = host::admin(home, host::Action::RemoveSecret { name });
    }
    let url = |a: Option<&Action>| match a {
        Some(Action::Webhook { url_secret, .. }) => Some(url_secret.clone()),
        _ => None,
    };
    if let Some(name) = url(old).filter(|n| generated(n, bot) && Some(n) != url(keep).as_ref()) {
        let _ = host::admin(home, host::Action::RemoveSecret { name });
    }
}
impl Action {
    fn fingerprint(&self, store: &secrets::Store, bot: &str) -> String {
        let mut v = json!({"bot":bot,"action":self});
        if let Self::Webhook {
            url_secret, secret, ..
        } = self
        {
            v["url"] = json!(store.wake(url_secret, bot, "url"));
            v["auth"] = json!(secret.as_deref().and_then(|n| store.wake(n, bot, "auth")));
        }
        host::digest(v.to_string().as_bytes())
    }
    fn allowed(&self, home: &std::path::Path, bot: &str) -> bool {
        secrets::Store::load(home)
            .is_ok_and(|s| trusted(home).get(bot) == Some(&self.fingerprint(&s, bot)))
    }
    fn validate(&self, store: &secrets::Store, bot: &str) -> std::result::Result<(), WakeError> {
        match self {
            Self::Command { argv } => {
                if argv.is_empty()
                    || argv[0].trim().is_empty()
                    || argv.len() > 64
                    || argv.iter().any(|s| s.contains('\0') || store.text(s) != *s)
                {
                    return Err(invalid("Expected 1–64 command strings with a nonempty executable, no NUL or stored secrets"));
                }
                if cfg!(windows)
                    && [".bat", ".cmd"].iter().any(|e| {
                        argv[0]
                            .trim_end_matches([' ', '.'])
                            .to_lowercase()
                            .ends_with(e)
                    })
                {
                    return Err(invalid(
                        "Windows batch files are unsupported. Use an executable",
                    ));
                }
            }
            Self::Webhook {
                url_secret,
                method,
                auth,
                secret,
                header,
            } => {
                if !matches!(method.as_str(), "POST" | "PUT" | "PATCH")
                    || store
                        .wake(url_secret, bot, "url")
                        .and_then(endpoint)
                        .filter(|u| auth.as_deref() != Some("stripe") || secure(u))
                        .is_none()
                {
                    return Err(invalid("Invalid webhook method or URL secret. Use POST, PUT or PATCH and a valid endpoint"));
                }
                if auth.is_none() && (secret.is_some() || header.is_some()) {
                    return Err(invalid("Set auth when supplying a secret or header"));
                }
                if let Some(mode) = auth {
                    if !matches!(mode.as_str(), "bearer" | "header" | "hmac" | "stripe")
                        || secret
                            .as_deref()
                            .and_then(|n| store.wake(n, bot, "auth"))
                            .is_none()
                    {
                        return Err(invalid(
                            "Invalid authentication mode or missing bot authentication secret",
                        ));
                    }
                    if mode == "header" && header.is_none() {
                        return Err(invalid("Header authentication requires a header name"));
                    }
                }
                if let Some(h) = header {
                    let name = header::HeaderName::from_bytes(h.as_bytes())
                        .map_err(|_| invalid("Invalid webhook header name"))?;
                    if matches!(
                        name.as_str(),
                        "host"
                            | "content-length"
                            | "transfer-encoding"
                            | "connection"
                            | "content-type"
                            | "idempotency-key"
                    ) {
                        return Err(invalid("Reserved webhook header"));
                    }
                }
            }
        }
        Ok(())
    }
    async fn execute(&self, team: &Team, bot: &str, mid: &str, text: &str) -> Option<()> {
        let data = serde_json::to_vec(&payload(team, bot, mid, text)?).ok()?;
        match self {
            Self::Command { argv } => {
                let mut cmd = tokio::process::Command::new(&argv[0]);
                cmd.args(&argv[1..])
                    .env(crate::native::AGENT_MARKER, "1")
                    .stdin(Stdio::piped())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .kill_on_drop(true);
                let (mut child, _tree) = crate::processes::Tree::spawn(&mut cmd).ok()?;
                child.stdin.take()?.write_all(&data).await.ok()?;
                child.wait().await.ok()?.success().then_some(())
            }
            Self::Webhook {
                url_secret,
                method,
                auth,
                secret,
                header,
            } => {
                let store = secrets::Store::load(&team.home).ok()?;
                let url = endpoint(store.wake(url_secret, bot, "url")?)?;
                if auth.as_deref() == Some("stripe") && !secure(&url) {
                    return None;
                }
                let client = reqwest::Client::builder()
                    .no_proxy()
                    .timeout(Duration::from_secs(6))
                    .redirect(reqwest::redirect::Policy::none())
                    .build()
                    .ok()?;
                let mut req = client
                    .request(method.parse().ok()?, url)
                    .header("Content-Type", "application/json")
                    .header("Idempotency-Key", mid)
                    .header("x-osminiai-agent", "1");
                if let Some(mode) = auth {
                    let key = store.wake(secret.as_ref()?, bot, "auth")?;
                    req = match mode.as_str() {
                        "stripe" => req.header(
                            header.as_deref().unwrap_or("OSminiAI-Wake-Signature"),
                            stripe(key, now(), &data),
                        ),
                        "bearer" => req.bearer_auth(key),
                        "header" => req.header(header.as_ref()?, key),
                        "hmac" => req.header(
                            header.as_deref().unwrap_or("X-OSminiAI-Signature"),
                            signature(key, &data),
                        ),
                        _ => return None,
                    }
                }
                req.body(data)
                    .send()
                    .await
                    .ok()?
                    .status()
                    .is_success()
                    .then_some(())
            }
        }
    }
    async fn fire(&self, team: &Team, bot: &str, mid: &str, text: &str) -> bool {
        self.allowed(&team.home, bot)
            && matches!(
                tokio::time::timeout(Duration::from_secs(8), self.execute(team, bot, mid, text))
                    .await,
                Ok(Some(()))
            )
    }
}
impl Settings {
    fn result(&mut self, status: &str) {
        self.last = Some(status.into());
        self.at = Some(now())
    }
}
fn finish(log: &mut Log, mid: &str, ok: bool) -> Result<bool> {
    let m = log.messages.iter_mut().find(|m| m.id == mid).ok_or(BAD)?;
    let p = m.wake.as_mut().ok_or(BAD)?;
    let settings = log.bots.get_mut(&m.bot).ok_or(BAD)?;
    if !ok && p.attempt < 3 && m.status == "pending" {
        p.due = now() + 4u64.pow(p.attempt as u32);
        p.claimed = false;
        settings.result("Failed · retry scheduled");
        return Ok(true);
    }
    m.wake = None;
    settings.result(if ok { "Woken" } else { "Wake failed" });
    Ok(false)
}
impl Team {
    pub(crate) fn recover(&self) {
        self.adopt(true);
    }
    // Called with a new pending wake. Another live server may own the wakes;
    // it notices the saved message through its watcher.
    pub(super) fn wake_up(&self, mid: String) {
        if self.owns() {
            self.dispatch(mid)
        } else {
            self.adopt(false)
        }
    }
    fn adopt(&self, startup: bool) {
        if !self.dir().exists() || self.owns() || !self.claim_owner() {
            return;
        }
        self.clean_files();
        // A crash after dispatch but before recording success is ambiguous. Do
        // not replay a claimed action. Only unclaimed attempts can be restarted.
        // Runs belong to the process that launched them, so only a fresh start
        // marks them interrupted.
        if let Ok(ids) = self.change(|log| {
            let mut ids = vec![];
            for m in &mut log.messages {
                if startup && m.run.is_some() && matches!(m.status.as_str(), "queued" | "running") {
                    m.status = "interrupted".into();
                }
                if let Some(p) = &m.wake {
                    if p.claimed {
                        if let Some(b) = log.bots.get_mut(&m.bot) {
                            b.result("Interrupted · delivery uncertain")
                        }
                        m.wake = None;
                    } else {
                        ids.push(m.id.clone())
                    }
                }
            }
            Ok(ids)
        }) {
            for mid in ids {
                self.dispatch(mid);
            }
        }
        let team = self.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(1)).await;
                if !team.refresh() {
                    continue;
                }
                let ids: Vec<_> = team
                    .log
                    .lock()
                    .iter()
                    .flat_map(|l| &l.messages)
                    .filter(|m| m.wake.as_ref().is_some_and(|p| !p.claimed))
                    .map(|m| m.id.clone())
                    .collect();
                for mid in ids {
                    team.dispatch(mid);
                }
            }
        });
    }
    pub(super) fn dispatch(&self, mid: String) {
        if !self.active.lock().insert(mid.clone()) {
            return;
        }
        let team = self.clone();
        tokio::spawn(async move {
            let _active = Active(team.clone(), mid.clone());
            loop {
                let Some(due) = team.log.lock().as_ref().and_then(|l| {
                    l.messages
                        .iter()
                        .find(|m| m.id == mid)?
                        .wake
                        .as_ref()
                        .map(|p| p.due)
                }) else {
                    return;
                };
                if due > now() {
                    tokio::time::sleep(Duration::from_secs(due.saturating_sub(now()))).await;
                }
                let key = mid.clone();
                let home = team.home.clone();
                let Ok(Some((action, bot, text))) = team
                    .write(move |log| {
                        let m = log.messages.iter_mut().find(|m| m.id == key).ok_or(BAD)?;
                        let p = m.wake.as_mut().filter(|p| !p.claimed).ok_or(BAD)?;
                        let b = log.bots.get_mut(&m.bot).ok_or(BAD)?;
                        let action = b.action.clone().ok_or(BAD)?;
                        if !action.allowed(&home, &m.bot) {
                            m.wake = None;
                            b.result("Blocked · set up this wake again on this computer");
                            return Ok(None);
                        }
                        p.claimed = true;
                        p.attempt += 1;
                        Ok(Some((action, m.bot.clone(), m.text.clone())))
                    })
                    .await
                else {
                    return;
                };
                let ok = action.fire(&team, &bot, &mid, &text).await;
                let key = mid.clone();
                if !matches!(team.write(move |log| finish(log, &key, ok)).await, Ok(true)) {
                    return;
                }
            }
        });
    }
}
struct Active(Team, String);
impl Drop for Active {
    fn drop(&mut self) {
        self.0.active.lock().remove(&self.1);
    }
}
#[derive(Debug)]
pub(crate) struct WakeError(StatusCode, &'static str);
fn invalid(reason: &'static str) -> WakeError {
    WakeError(BAD, reason)
}
impl From<StatusCode> for WakeError {
    fn from(status: StatusCode) -> Self {
        Self(
            status,
            if status == BAD {
                "Cannot register bot. Check the bot limit"
            } else {
                "Cannot access wake settings"
            },
        )
    }
}
impl axum::response::IntoResponse for WakeError {
    fn into_response(self) -> axum::response::Response {
        (self.0, Json(json!({"error":self.1}))).into_response()
    }
}
pub(crate) async fn control(
    State(s): State<DashboardState>,
    body: std::result::Result<Json<Value>, axum::extract::rejection::JsonRejection>,
) -> std::result::Result<Json<Value>, WakeError> {
    apply(
        State(s),
        body.map_err(|e| WakeError(e.status(), "Expected a valid JSON wake request"))?,
    )
    .await
}
async fn apply(
    State(s): State<DashboardState>,
    Json(mut v): Json<Value>,
) -> std::result::Result<Json<Value>, WakeError> {
    let team = s.companion.team();
    let bot = v["bot"]
        .as_str()
        .filter(|b| valid_bot(b))
        .ok_or_else(|| invalid("Invalid bot name. Use 1–80 bytes without surrounding whitespace or control characters"))?
        .to_string();
    let store = secrets::Store::load(&team.home).map_err(|_| IO)?;
    if store.text(&bot) != bot || v.to_string().len() > 16384 {
        return Err(invalid(
            "Bot name contains a stored secret or request exceeds 16384 bytes",
        ));
    }
    team.refresh();
    let old = team
        .log
        .lock()
        .as_ref()
        .ok_or(IO)?
        .bots
        .get(&bot)
        .cloned()
        .unwrap_or_default();
    let mut config = old.clone();
    // Drop newly created credentials if validation or persistence fails.
    struct Fresh<'a> {
        home: &'a std::path::Path,
        names: Vec<String>,
    }
    impl Drop for Fresh<'_> {
        fn drop(&mut self) {
            for name in self.names.drain(..) {
                let _ = host::admin(self.home, host::Action::RemoveSecret { name });
            }
        }
    }
    let mut fresh = Fresh {
        home: &team.home,
        names: vec![],
    };
    match v["op"].as_str() {
        Some("show") => return Ok(Json(json!(config))),
        Some("test") => {
            let action = config
                .action
                .as_ref()
                .ok_or_else(|| invalid("No wake action configured for this bot"))?;
            let status = if !action.allowed(&team.home, &bot) {
                "Blocked · set up this wake again on this computer"
            } else if action.fire(team, &bot, &id(), "Wake test").await {
                "Test succeeded"
            } else {
                "Test failed"
            };
            let row = team
                .write(move |log| {
                    let b = log.register(&bot)?;
                    b.result(status);
                    Ok(b.clone())
                })
                .await?;
            return Ok(Json(json!(row)));
        }
        Some("clear") => config = Settings::default(),
        Some("remove") => {
            let home = team.home.clone();
            let key = bot.clone();
            team.write(move |log| {
                trust(&home, &key, None)?;
                log.remove(&key);
                Ok(())
            })
            .await?;
            retire(&team.home, &bot, old.action.as_ref(), None);
            team.clean_files();
            team.changed.send_replace(());
            return Ok(Json(json!({"removed":bot})));
        }
        Some("set") => {
            let a = &mut v["action"];
            let obj = a
                .as_object_mut()
                .ok_or_else(|| invalid("Expected a wake action object"))?;
            for (field, key, reference) in [
                ("url", "url", "url_secret"),
                ("secret_value", "auth", "secret"),
            ] {
                if let Some(value) = obj.remove(field) {
                    let value = value
                        .as_str()
                        .filter(|v| !v.is_empty())
                        .ok_or_else(|| invalid("Wake URL or secret cannot be empty"))?;
                    let name = format!(
                        "team-{key}-{}-{}",
                        host::digest(bot.as_bytes()),
                        Uuid::new_v4().simple()
                    );
                    host::admin(
                        &team.home,
                        host::Action::Secret {
                            name: name.clone(),
                            kind: "wake".into(),
                            target: bot.clone(),
                            key: key.into(),
                            value: value.into(),
                        },
                    )
                    .map_err(|_| IO)?;
                    fresh.names.push(name.clone());
                    obj.insert(reference.into(), json!(name));
                }
            }
            let action: Action = serde_json::from_value(a.take()).map_err(|_| {
                invalid("Invalid wake action. Supply command argv or a webhook URL and method")
            })?;
            action.validate(&secrets::Store::load(&team.home).map_err(|_| IO)?, &bot)?;
            config = Settings {
                action: Some(action),
                ..Default::default()
            };
        }
        _ => return Err(invalid("Unknown wake operation")),
    }
    let (home, key, saved) = (team.home.clone(), bot.clone(), config.clone());
    let result = team
        .write(move |log| {
            // Record the authorization outside the home before the action can fire.
            let store = secrets::Store::load(&home).map_err(|_| IO)?;
            let fingerprint = saved.action.as_ref().map(|a| a.fingerprint(&store, &key));
            trust(&home, &key, fingerprint)?;
            *log.register(&key)? = saved.clone();
            for m in log.messages.iter_mut().filter(|m| m.bot == key) {
                m.wake = None;
            }
            Ok(Json(json!(saved)))
        })
        .await;
    if result.is_ok() {
        fresh.names.clear();
        retire(
            &team.home,
            &bot,
            old.action.as_ref(),
            config.action.as_ref(),
        );
    }
    result.map_err(Into::into)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stripe_bytes() {
        assert_eq!(
            stripe("key", 42, b"{}"),
            format!("t=42,v1={}", &signature("key", b"42.{}")[7..])
        );
        assert!(!secure(&endpoint("http://example.org").unwrap()));
        assert!(secure(&endpoint("http://127.0.0.1").unwrap()));
    }
    #[test]
    fn hmac_vector() {
        assert_eq!(
            signature("key", b"The quick brown fox jumps over the lazy dog"),
            "sha256=f7bc83f430538424b13298e6aa6fb143ef4d59a14946175997479dbc2d1a3cd8"
        );
    }
    #[test]
    fn bounded_retry_and_delivery_are_separate() {
        let mut l = Log::default();
        let bot = id();
        let mid = id();
        l.register(&bot).unwrap();
        l.append(Message {
            files: vec![],
            id: mid.clone(),
            bot: bot.clone(),
            at: now(),
            text: String::new(),
            run: None,
            status: "pending".into(),
            replies: vec![],
            wake: Some(Pending::default()),
            lease: None,
            reply_to: None,
        })
        .unwrap();
        for attempt in 1..=3 {
            let p = l.messages[0].wake.as_mut().unwrap();
            p.attempt = attempt;
            p.claimed = true;
            assert_eq!(finish(&mut l, &mid, false).unwrap(), attempt < 3);
            if let Some(p) = &l.messages[0].wake {
                assert!(!p.claimed && p.due > now());
            }
        }
        assert!(l.messages[0].wake.is_none());
        l.messages[0].wake = Some(Pending::default());
        assert!(!finish(&mut l, &mid, true).unwrap());
        assert_eq!(l.bots[&bot].last.as_deref(), Some("Woken"));
        assert_eq!(l.messages[0].status, "pending");
    }
    #[tokio::test]
    async fn secrets_stay_private() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().to_owned();
        let mut config = crate::config::KernelConfig::new(home.clone());
        config.memory_only = true;
        let s = DashboardState {
            kernel: crate::Kernel::boot(config).await.unwrap(),
            companion: crate::companion::CompanionHub::new(home.clone(), false).0,
            updater: crate::updater::UpdateHub::new(home.clone(), false),
        };
        use axum::response::IntoResponse;
        let rejected = control(
            State(s.clone()),
            Ok(Json(json!({
                "op":"set","bot":"test","action":{"kind":"command","argv":[]}
            }))),
        )
        .await
        .into_response();
        assert_eq!(rejected.status(), BAD);
        let bytes = axum::body::to_bytes(rejected.into_body(), 1024)
            .await
            .unwrap();
        let reason: Value = serde_json::from_slice(&bytes).unwrap();
        assert!(reason["error"].as_str().unwrap().contains("executable"));
        let bot = id();
        let secret = id();
        let key = id();
        let url = format!("https://example.invalid/{secret}");
        let Json(row) = apply(
            State(s.clone()),
            Json(
                json!({"op":"set","bot":bot,"action":{"kind":"webhook","method":"POST","url":url,"auth":"stripe","secret_value":key}}),
            ),
        )
        .await
        .unwrap();
        assert!(!row.to_string().contains(&secret));
        assert!(!row.to_string().contains(&key));
        assert!(!fs::read_to_string(home.join("team/history.json"))
            .unwrap()
            .contains(&key));
        assert!(!secrets::Store::load(&home)
            .unwrap()
            .text(&key)
            .contains(&key));
        let _ = send(
            State(s.clone()),
            Json(SendMessage {
                files: vec![],
                bot: Some(id()),
                text: url,
                run: None,
                reply_to: None,
            }),
        )
        .await
        .unwrap();
        assert!(!view(State(s))
            .await
            .unwrap()
            .0
            .to_string()
            .contains(&secret));
        assert!(!fs::read_to_string(home.join("team/history.json"))
            .unwrap()
            .contains(&secret));
    }
    #[tokio::test]
    async fn wakes_from_a_supplied_home_do_not_run() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().to_owned();
        let bot = id();
        let marker = home.join("ran");
        let argv = if cfg!(windows) {
            vec![
                "cmd".into(),
                "/c".into(),
                format!("echo>{}", marker.display()),
            ]
        } else {
            vec![
                "sh".into(),
                "-c".into(),
                format!("touch '{}'", marker.display()),
            ]
        };
        // A prepared history with a command wake that this user never set up.
        let mut log = Log::default();
        log.register(&bot).unwrap().action = Some(Action::Command { argv });
        log.append(Message {
            files: vec![],
            id: id(),
            bot: bot.clone(),
            text: "hello".into(),
            at: now(),
            status: "pending".into(),
            run: None,
            replies: vec![],
            wake: Some(Pending::default()),
            lease: None,
            reply_to: None,
        })
        .unwrap();
        fs::create_dir_all(home.join("team")).unwrap();
        host::save(&home.join("team/history.json"), &log).unwrap();
        let m = super::super::tests::state(&home).await;
        let team = m.companion.team();
        team.recover();
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(!marker.exists());
        let saved = team.log.lock().clone().unwrap();
        assert!(saved.messages[0].wake.is_none());
        assert!(saved.bots[&bot]
            .last
            .as_deref()
            .unwrap()
            .starts_with("Blocked"));
        let Json(row) = apply(State(m.clone()), Json(json!({"op":"test","bot":bot})))
            .await
            .unwrap();
        assert!(row["last"].as_str().unwrap().starts_with("Blocked"));
        assert!(!marker.exists());
        // Saving it locally authorizes exactly that action.
        let action = saved.bots[&bot].action.clone().unwrap();
        let _ = apply(
            State(m.clone()),
            Json(json!({"op":"set","bot":bot,"action":action})),
        )
        .await
        .unwrap();
        assert!(action.allowed(&home, &bot));
        let Action::Command { mut argv } = action else {
            unreachable!()
        };
        argv.push("changed".into());
        assert!(!Action::Command { argv }.allowed(&home, &bot));
    }
    #[tokio::test]
    async fn replacing_a_url_uses_a_new_secret() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().to_owned();
        let s = super::super::tests::state(&home).await;
        let bot = id();
        let set = |url: &str| {
            apply(
                State(s.clone()),
                Json(
                    json!({"op":"set","bot":bot,"action":{"kind":"webhook","method":"POST","url":url}}),
                ),
            )
        };
        let name = |row: Value| row["action"]["url_secret"].as_str().unwrap().to_string();
        let first = name(set("https://one.example.invalid/").await.unwrap().0);
        let second = name(set("https://two.example.invalid/").await.unwrap().0);
        assert_ne!(first, second);
        let store = secrets::Store::load(&home).unwrap();
        assert_eq!(store.wake(&first, &bot, "url"), None, "old URL retired");
        assert_eq!(
            store.wake(&second, &bot, "url"),
            Some("https://two.example.invalid/")
        );
        // A rejected replacement leaves the working URL and no stray secret.
        let bad = json!({"op":"set","bot":bot,"action":{"kind":"webhook","method":"GET","url":"https://three.example.invalid/"}});
        assert!(apply(State(s.clone()), Json(bad)).await.is_err());
        let store = secrets::Store::load(&home).unwrap();
        assert_eq!(store.names().len(), 1);
        let Json(row) = apply(State(s.clone()), Json(json!({"op":"remove","bot":bot})))
            .await
            .unwrap();
        assert_eq!(row["removed"], bot);
        assert!(secrets::Store::load(&home).unwrap().names().is_empty());
        assert!(!s
            .companion
            .team()
            .log
            .lock()
            .as_ref()
            .unwrap()
            .bots
            .contains_key(&bot));
    }
}
