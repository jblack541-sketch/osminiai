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
fn signature(secret: &str, data: &[u8]) -> String {
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes());
    format!("sha256={}", hex::encode(hmac::sign(&key, data)))
}
fn endpoint(url: &str) -> Option<reqwest::Url> {
    web(url).filter(|u| u.fragment().is_none())
}
impl Action {
    fn validate(&self, store: &secrets::Store, bot: &str, supplied_url: bool) -> Result<()> {
        match self {
            Self::Command { argv } => {
                if argv.is_empty()
                    || argv[0].trim().is_empty()
                    || argv.len() > 64
                    || argv.iter().any(|s| s.contains('\0') || store.text(s) != *s)
                {
                    return Err(BAD);
                }
                if cfg!(windows)
                    && [".bat", ".cmd"].iter().any(|e| {
                        argv[0]
                            .trim_end_matches([' ', '.'])
                            .to_lowercase()
                            .ends_with(e)
                    })
                {
                    return Err(BAD);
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
                    || !supplied_url
                        && store
                            .wake(url_secret, bot, "url")
                            .and_then(endpoint)
                            .is_none()
                {
                    return Err(BAD);
                }
                if auth.is_none() && (secret.is_some() || header.is_some()) {
                    return Err(BAD);
                }
                if let Some(mode) = auth {
                    if !matches!(mode.as_str(), "bearer" | "header" | "hmac")
                        || secret
                            .as_deref()
                            .and_then(|n| store.wake(n, bot, "auth"))
                            .is_none()
                    {
                        return Err(BAD);
                    }
                    if mode == "header" && header.is_none() {
                        return Err(BAD);
                    }
                }
                if let Some(h) = header {
                    let name = header::HeaderName::from_bytes(h.as_bytes()).map_err(|_| BAD)?;
                    if matches!(
                        name.as_str(),
                        "host"
                            | "content-length"
                            | "transfer-encoding"
                            | "connection"
                            | "content-type"
                            | "idempotency-key"
                    ) {
                        return Err(BAD);
                    }
                }
            }
        }
        Ok(())
    }
    async fn execute(&self, team: &Team, bot: &str, mid: &str, text: &str) -> Option<()> {
        let reply_url = team
            .log
            .lock()
            .as_ref()?
            .address
            .as_ref()
            .map(|a| format!("{a}/api/team/post"));
        let data = serde_json::to_vec(
            &json!({"bot":bot,"text":text,"message_id":mid,"reply_url":reply_url}),
        )
        .ok()?;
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
                let client = reqwest::Client::builder()
                    .no_proxy()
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
        matches!(
            tokio::time::timeout(Duration::from_secs(8), self.execute(team, bot, mid, text)).await,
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
        if !self.dir().exists() {
            return;
        }
        self.clean_files();
        // A crash after dispatch but before recording success is ambiguous. Do
        // not replay a claimed action. Only unclaimed attempts can be restarted.
        if let Ok(ids) = self.change(|log| {
            let mut ids = vec![];
            for m in &mut log.messages {
                if m.run.is_some() && matches!(m.status.as_str(), "queued" | "running") {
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
    }
    pub(super) fn dispatch(&self, mid: String) {
        let team = self.clone();
        tokio::spawn(async move {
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
                let Ok((action, bot, text)) = team
                    .write(move |log| {
                        let m = log.messages.iter_mut().find(|m| m.id == key).ok_or(BAD)?;
                        let p = m.wake.as_mut().filter(|p| !p.claimed).ok_or(BAD)?;
                        p.claimed = true;
                        p.attempt += 1;
                        let action = log
                            .bots
                            .get(&m.bot)
                            .and_then(|b| b.action.clone())
                            .ok_or(BAD)?;
                        Ok((action, m.bot.clone(), m.text.clone()))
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
pub(crate) async fn control(State(s): State<DashboardState>, Json(mut v): Json<Value>) -> Reply {
    let team = s.companion.team();
    let bot = v["bot"]
        .as_str()
        .filter(|b| valid_bot(b))
        .ok_or(BAD)?
        .to_string();
    let store = secrets::Store::load(&team.home).map_err(|_| IO)?;
    if store.text(&bot) != bot || v.to_string().len() > 16384 {
        return Err(BAD);
    }
    let mut config = team
        .log
        .lock()
        .as_ref()
        .ok_or(IO)?
        .bots
        .get(&bot)
        .cloned()
        .unwrap_or_default();
    match v["op"].as_str() {
        Some("show") => return Ok(Json(json!(config))),
        Some("test") => {
            let ok = config
                .action
                .as_ref()
                .ok_or(BAD)?
                .fire(team, &bot, &id(), "Wake test")
                .await;
            let row = team
                .write(move |log| {
                    let b = log.register(&bot)?;
                    b.result(if ok { "Test succeeded" } else { "Test failed" });
                    Ok(b.clone())
                })
                .await?;
            return Ok(Json(json!(row)));
        }
        Some("clear") => config = Settings::default(),
        Some("set") => {
            let a = &mut v["action"];
            if let Some(url) = a.as_object_mut().and_then(|o| o.remove("url")) {
                let url = url.as_str().filter(|u| endpoint(u).is_some()).ok_or(BAD)?;
                let name = format!("team-url-{}", host::digest(bot.as_bytes()));
                // Check the entire replacement before changing a working URL.
                a["url_secret"] = json!(name);
                let proposed: Action = serde_json::from_value(a.clone()).map_err(|_| BAD)?;
                proposed.validate(&store, &bot, true)?;
                host::admin(
                    &team.home,
                    host::Action::Secret {
                        name: name.clone(),
                        kind: "wake".into(),
                        target: bot.clone(),
                        key: "url".into(),
                        value: url.into(),
                    },
                )
                .map_err(|_| IO)?;
            }
            let action: Action = serde_json::from_value(a.take()).map_err(|_| BAD)?;
            action.validate(
                &secrets::Store::load(&team.home).map_err(|_| IO)?,
                &bot,
                false,
            )?;
            config = Settings {
                action: Some(action),
                ..Default::default()
            };
        }
        _ => return Err(BAD),
    }
    team.write(move |log| {
        *log.register(&bot)? = config.clone();
        for m in log.messages.iter_mut().filter(|m| m.bot == bot) {
            m.wake = None;
        }
        Ok(Json(json!(config)))
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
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
            id: mid.clone(),
            bot: bot.clone(),
            at: now(),
            text: String::new(),
            run: None,
            status: "pending".into(),
            replies: vec![],
            wake: Some(Pending::default()),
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
        let bot = id();
        let secret = id();
        let url = format!("https://example.invalid/{secret}");
        let Json(row) = control(
            State(s.clone()),
            Json(
                json!({"op":"set","bot":bot,"action":{"kind":"webhook","method":"POST","url":url}}),
            ),
        )
        .await
        .unwrap();
        assert!(!row.to_string().contains(&secret));
        let _ = send(
            State(s.clone()),
            Json(SendMessage {
                bot: Some(id()),
                text: url,
                run: None,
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
}
