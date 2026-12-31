use super::*;
use chrono::{DateTime, Utc};
use std::collections::BTreeMap;

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct State {
    consecutive_failures: u32,
    first_failure_at: Option<DateTime<Utc>>,
    last_failure_at: Option<DateTime<Utc>>,
    last_success_at: Option<DateTime<Utc>>,
    last_heartbeat_at: Option<DateTime<Utc>>,
    last_error: Option<String>,
    last_error_kind: Option<String>,
}

#[derive(Serialize)]
pub(super) struct HealthSnapshot {
    host: String,
    pub queued_count: usize,
    oldest_queued_at: Option<DateTime<Utc>>,
    pub oldest_queued_age_secs: u64,
    outage_age_secs: u64,
    pub consecutive_failures: u32,
    pub last_success_at: Option<DateTime<Utc>>,
    last_error_kind: Option<String>,
    last_error: Option<String>,
    pub stuck: bool,
    pub warning: Option<String>,
    hint: &'static str,
}

impl Failure {
    pub(super) fn kind(&self) -> &'static str {
        match self.status {
            401 | 403 => return "unauthorized",
            500..=599 => return "server_error",
            408 => return "timeout",
            407 => return "proxy",
            _ => {}
        }
        let message = self.message.to_ascii_lowercase();
        let has = |words: &[&str]| words.iter().any(|s| message.contains(s));
        if has(&["proxy connect", "proxy error", "tunnel error"]) {
            "proxy"
        } else if has(&["connection refused", "actively refused", "os error 10061"]) {
            "connection_refused"
        } else if has(&["dns", "failed to lookup address", "name resolution"]) {
            "dns"
        } else if has(&["timed out", "timeout", "deadline"]) {
            "timeout"
        } else if has(&["certificate", "tls", "ssl"]) {
            "tls"
        } else if self.status == 0
            && (self.transient
                || has(&["connect error", "transport", "network", "connection reset"]))
        {
            "network"
        } else {
            "other"
        }
    }
}

fn setting(name: &str, default: u64) -> u64 {
    var(name).and_then(|v| v.parse().ok()).unwrap_or(default)
}

fn duration(secs: u64) -> String {
    match secs {
        0..60 => format!("{secs} s"),
        60..7200 => format!("{} min", secs / 60),
        _ => format!("{} h {} min", secs / 3600, secs / 60 % 60),
    }
}

fn load(home: &Path) -> Result<BTreeMap<String, State>> {
    match fs::read(home.join("team-health.json")) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes).unwrap_or_default()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Default::default()),
        Err(e) => Err(e.into()),
    }
}

fn edit<T>(
    home: &Path,
    host: String,
    update: impl FnOnce(&mut State) -> Option<T>,
) -> Result<Option<T>> {
    let lock = lockfile(home, "team-health.lock")?;
    lock.lock()?;
    let mut states = load(home)?;
    let Some(result) = update(states.entry(host).or_default()) else {
        return Ok(None);
    };
    let mut tmp = tempfile::NamedTempFile::new_in(home)?;
    serde_json::to_writer(&mut tmp, &states)?;
    tmp.as_file().sync_all()?;
    tmp.persist(home.join("team-health.json"))
        .map_err(|e| e.error)?;
    Ok(Some(result))
}

impl Connection {
    pub(super) fn note(&self, failure: Option<&Failure>) {
        if let Err(e) = edit(&self.home, self.origin(), |s| {
            let now = Utc::now();
            if let Some(f) = failure {
                s.consecutive_failures = s.consecutive_failures.saturating_add(1);
                s.first_failure_at.get_or_insert(now);
                s.last_failure_at = Some(now);
                s.last_error = Some(f.message.clone());
                s.last_error_kind = Some(f.kind().into());
            } else {
                s.consecutive_failures = 0;
                s.first_failure_at = None;
                s.last_success_at = Some(now);
                s.last_error = None;
                s.last_error_kind = None;
            }
            Some(())
        }) {
            eprintln!("Cannot save Team health: {e}");
        }
    }

    pub(super) fn snapshot(&self) -> Result<HealthSnapshot> {
        let host = self.origin();
        let state = load(&self.home)?.remove(&host).unwrap_or_default();
        let queue = read_queue(&self.home)?;
        let queued = queue.iter().filter(|i| i.host == host);
        let queued_count = queued.clone().count();
        let oldest_queued_at = queued.map(|i| i.queued_at).min();
        let now = Utc::now();
        let age =
            |t: Option<DateTime<Utc>>| t.map_or(0, |at| (now - at).num_seconds().max(0) as u64);
        let oldest_queued_age_secs = age(oldest_queued_at);
        let outage_age_secs = oldest_queued_age_secs.max(age(state.first_failure_at));
        let stuck = (queued_count > 0 || state.consecutive_failures > 0)
            && (outage_age_secs >= setting("STUCK_SECS", 600)
                || u64::from(state.consecutive_failures) >= setting("STUCK_FAILURES", 5));
        let warning = stuck.then(|| format!(
            "Warning: Team host {} for {}, {queued_count} posts waiting ({}): {}. Try: osminiai team doctor",
            if state.consecutive_failures == 0 {"has pending posts"} else {"unreachable"},
            duration(outage_age_secs), state.last_error_kind.as_deref().unwrap_or("outbox"),
            state.last_error.as_deref().unwrap_or("Delivery pending")));
        Ok(HealthSnapshot {
            host,
            queued_count,
            oldest_queued_at,
            oldest_queued_age_secs,
            outage_age_secs,
            consecutive_failures: state.consecutive_failures,
            last_success_at: state.last_success_at,
            last_error_kind: state.last_error_kind,
            last_error: state.last_error,
            stuck,
            warning,
            hint: "Run: osminiai team doctor",
        })
    }

    pub(super) async fn recover(&self) -> usize {
        self.note(None);
        if !self.home.join("team-outbox.json").exists() {
            return 0;
        }
        match self.flush(true).await {
            Ok(sent) => {
                if sent > 0 {
                    eprintln!("Delivered {sent} queued post(s) from outbox.");
                }
                sent
            }
            Err(e) => {
                eprintln!("Cannot flush Team outbox: {e}");
                0
            }
        }
    }

    pub(super) fn inspect(&self, v: &mut Value, machine: bool, sent: usize) -> Result<bool> {
        if sent > 0 && machine && v.is_object() {
            v["outbox_flushed"] = json!(sent);
        }
        let snapshot = self.snapshot()?;
        if let Some(warning) = &snapshot.warning {
            eprintln!("{warning}");
            if machine {
                if !v.is_object() {
                    *v = json!({"items":v});
                }
                v["health"] = json!(snapshot);
            }
        }
        Ok(snapshot.stuck)
    }

    pub(super) async fn connected(
        &self,
        result: std::result::Result<Value, Failure>,
        machine: bool,
        bot: Option<&str>,
    ) -> Result<(Value, usize)> {
        let v = match result {
            Ok(v) => v,
            Err(f) => {
                self.note(Some(&f));
                self.check_error(&f.message, machine)?;
                return Err(f.into());
            }
        };
        let sent = self.recover().await;
        if let Some(bot) = bot {
            let _ = maybe_send_heartbeat(&self.home, self, bot).await;
        }
        Ok((v, sent))
    }

    pub(super) async fn complete(
        &self,
        result: std::result::Result<Value, Failure>,
        machine: bool,
        bot: Option<&str>,
    ) -> Result<Value> {
        let (mut v, sent) = self.connected(result, machine, bot).await?;
        if self.inspect(&mut v, machine, sent)? {
            if machine {
                println!("{v}");
            }
            std::process::exit(EXIT_STUCK)
        }
        Ok(v)
    }

    pub(super) fn check_error(&self, message: &str, machine: bool) -> Result<()> {
        let mut v = json!({"ok":false,"reachable":false,"error":message});
        if self.inspect(&mut v, machine, 0)? {
            if machine {
                println!("{v}");
            }
            std::process::exit(EXIT_STUCK)
        }
        Ok(())
    }

    pub(super) fn known_bot(&self) -> Option<String> {
        bot_name(None, self.bot.clone()).ok()
    }
}

pub(super) async fn maybe_send_heartbeat(home: &Path, c: &Connection, bot: &str) -> Result<()> {
    c.validate()?;
    let interval = setting("HEARTBEAT_SECS", 60);
    let queued = c.snapshot()?.queued_count;
    if edit(home, c.origin(), |s| {
        let now = Utc::now();
        if s.last_heartbeat_at
            .is_some_and(|t| t <= now && ((now - t).num_seconds() as u64) < interval)
        {
            return None;
        }
        s.last_heartbeat_at = Some(now);
        Some(())
    })?
    .is_none()
    {
        return Ok(());
    }
    let mut req =
        client(&c.url, c.proxy.as_deref(), 3)?.post(format!("{}/api/team/heartbeat", c.origin()));
    if !c.dashboard {
        req = req.bearer_auth(&c.token);
    }
    response(req.json(&json!({"bot":bot,"queued":queued}))).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failure_kinds() {
        for (message, status, kind) in [
            ("connection refused", 0, "connection_refused"),
            ("actively refused", 0, "connection_refused"),
            ("failed to lookup address", 0, "dns"),
            ("DNS error", 0, "dns"),
            ("deadline elapsed", 0, "timeout"),
            ("operation timed out", 0, "timeout"),
            ("proxy connect error", 0, "proxy"),
            ("", 401, "unauthorized"),
            ("", 403, "unauthorized"),
            ("timeout", 503, "server_error"),
            ("certificate invalid", 0, "tls"),
            ("connection reset", 0, "network"),
            ("bad input", 400, "other"),
        ] {
            assert_eq!(
                Failure {
                    status,
                    ..Failure::permanent(message)
                }
                .kind(),
                kind
            );
        }
    }

    #[test]
    fn per_origin_health_recovers_from_corruption_and_tracks_outage_age() {
        let home = tempfile::tempdir().unwrap();
        let c = Connection {
            home: home.path().into(),
            url: "https://EXAMPLE.org:443/".into(),
            ..Default::default()
        };
        fs::write(home.path().join("team-health.json"), b"{").unwrap();
        assert!(!c.snapshot().unwrap().stuck);
        let failure = Failure::permanent("DNS error");
        for _ in 0..4 {
            c.note(Some(&failure));
        }
        assert!(!c.snapshot().unwrap().stuck);
        c.note(Some(&failure));
        let h = c.snapshot().unwrap();
        assert_eq!(h.consecutive_failures, 5);
        assert!(h.stuck && h.warning.unwrap().contains("dns"));
        c.note(None);
        assert!(!c.snapshot().unwrap().stuck);
        let states = load(home.path()).unwrap();
        let state = &states["https://example.org"];
        assert!(state.first_failure_at.is_none() && state.last_success_at.is_some());
        edit_queue(home.path(), |items| {
            for (host, age) in [
                ("https://other.example", 9000),
                ("https://example.org", 620),
                ("https://example.org", 5),
            ] {
                items.push(OutboxEntry {
                    id: uuid::Uuid::new_v4(),
                    queued_at: Utc::now() - chrono::Duration::seconds(age),
                    attempts: 1,
                    last_error: "offline".into(),
                    host: host.into(),
                    post: Post::default(),
                });
            }
        })
        .unwrap();
        let h = c.snapshot().unwrap();
        assert_eq!(h.queued_count, 2);
        assert!(h.stuck && (620..650).contains(&h.outage_age_secs));
        edit(home.path(), c.origin(), |s| {
            s.first_failure_at = Some(Utc::now() - chrono::Duration::seconds(800));
            s.consecutive_failures = 1;
            Some(())
        })
        .unwrap();
        assert!(c.snapshot().unwrap().outage_age_secs >= 800);
        assert_eq!(duration(7201), "2 h 0 min");
    }
}
