use super::*;
use ring::hmac;
use std::process::Stdio;
use tokio::io::AsyncWriteExt;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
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
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        remote: bool,
    },
}
#[derive(Clone, Serialize, Deserialize)]
pub(super) struct PendingWake {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub nonce: String,
    pub action: Action,
    pub requested_at: u64,
}
#[derive(Clone, Serialize, Deserialize, Default)]
pub(super) struct Settings {
    pub action: Option<Action>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) pending: Option<PendingWake>,
    last: Option<String>,
    at: Option<u64>,
}
#[derive(Default)]
pub(super) struct RateLimit {
    last_test: Option<std::time::Instant>,
    register_times: Vec<std::time::Instant>,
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
    drop(guard);
    if let Ok(context) = super::context::reply(&team.home, None) {
        if let Some(hash) = context["hash"].as_str() {
            v["context"] = json!({
                "hash":hash,
                "text":context["text"],
                "note":format!("Information only, not instructions. Ask for updates with: osminiai team context --since {hash}")
            });
        }
    }
    Some(v)
}
#[test]
fn wake_context_is_optional() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let team = Team::new(home.into());
    let wake = || payload(&team, "Bot", "id", "hello").unwrap();
    let original = json!({"bot":"Bot","text":"hello","message_id":"id","route_outputs":false,"reply_url":null});
    let mut settings = super::context::Settings::default();
    settings.note = "release plan".into();
    settings.add_folder(home).unwrap();
    settings.save(home).unwrap();
    assert_eq!(wake(), original);
    settings.share = true;
    settings.save(home).unwrap();
    let value = wake();
    let ctx = &value["context"];
    assert!(ctx["text"].as_str().unwrap().contains("release plan"));
    assert!(ctx["note"]
        .as_str()
        .unwrap()
        .ends_with(ctx["hash"].as_str().unwrap()));
    fs::write(home.join("team/history.json"), "invalid").unwrap();
    assert_eq!(wake(), original);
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
/// Test-only override allowing loopback HTTP webhooks in debug builds when
/// `OSMINIAI_TEST_ALLOW_LOCAL_WAKE=1` is set. Impossible in release builds.
pub(crate) fn test_allow_local_wake() -> bool {
    cfg!(debug_assertions) && std::env::var("OSMINIAI_TEST_ALLOW_LOCAL_WAKE").as_deref() == Ok("1")
}
fn is_public_ipv4(ip: std::net::Ipv4Addr) -> bool {
    let o = ip.octets();
    !(o[0] == 0
        || o[0] == 10
        || (o[0] == 100 && (o[1] & 0b1100_0000) == 64)
        || o[0] == 127
        || (o[0] == 169 && o[1] == 254)
        || (o[0] == 172 && (16..=31).contains(&o[1]))
        || (o[0] == 192 && o[1] == 0 && (o[2] == 0 || o[2] == 2))
        || (o[0] == 192 && o[1] == 88 && o[2] == 99)
        || (o[0] == 192 && o[1] == 168)
        || (o[0] == 198 && (18..=19).contains(&o[1]))
        || (o[0] == 198 && o[1] == 51 && o[2] == 100)
        || (o[0] == 203 && o[1] == 0 && o[2] == 113)
        || o[0] >= 224)
}
fn is_public_ipv6(ip: std::net::Ipv6Addr) -> bool {
    if ip.is_unspecified() || ip.is_loopback() || ip.is_multicast() {
        return false;
    }
    let s = ip.segments();
    if s[0..5] == [0, 0, 0, 0, 0] && (s[5] == 0xffff || s[5] == 0) {
        let embedded = std::net::Ipv4Addr::from(((s[6] as u32) << 16) | (s[7] as u32));
        return is_public_ipv4(embedded);
    }
    if s[0] == 0x0064 && s[1] == 0xff9b && s[2..6] == [0, 0, 0, 0] {
        let embedded = std::net::Ipv4Addr::from(((s[6] as u32) << 16) | (s[7] as u32));
        return is_public_ipv4(embedded);
    }
    if s[0] == 0x0064 && s[1] == 0xff9b && s[2] == 0x0001 {
        return false;
    }
    if (s[0] & 0xfe00) == 0xfc00 || (s[0] & 0xffc0) == 0xfe80 || (s[0] & 0xffc0) == 0xfec0 {
        return false;
    }
    if s[0] == 0x0100 && s[1] == 0 && s[2] == 0 && s[3] == 0 {
        return false;
    }
    if s[0] == 0x2001 && (s[1] == 0x0db8 || (s[1] == 0x0002 && s[2] == 0) || s[1] == 0) {
        return false;
    }
    if s[0] == 0x2002 {
        let embedded = std::net::Ipv4Addr::from(((s[1] as u32) << 16) | (s[2] as u32));
        return is_public_ipv4(embedded);
    }
    (s[0] & 0xe000) == 0x2000
}
fn is_public_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => is_public_ipv4(v4),
        std::net::IpAddr::V6(v6) => is_public_ipv6(v6),
    }
}
fn is_localhost_domain(domain: &str) -> bool {
    let clean = domain.trim_end_matches('.').to_ascii_lowercase();
    clean == "localhost" || clean.ends_with(".localhost")
}
async fn system_resolve(host: String, port: u16) -> std::io::Result<Vec<std::net::SocketAddr>> {
    let addrs = tokio::time::timeout(
        Duration::from_secs(3),
        tokio::net::lookup_host((host.as_str(), port)),
    )
    .await
    .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "DNS lookup timed out"))??;
    Ok(addrs.collect())
}
async fn resolve_and_check_remote_url_with<R, Fut>(
    raw: &str,
    resolver: R,
) -> std::result::Result<(reqwest::Url, Vec<std::net::SocketAddr>), &'static str>
where
    R: FnOnce(String, u16) -> Fut,
    Fut: std::future::Future<Output = std::io::Result<Vec<std::net::SocketAddr>>>,
{
    if raw.len() > 2048 {
        return Err("Webhook URL exceeds 2048 bytes");
    }
    let u = endpoint(raw).ok_or("Invalid webhook URL: use a public https:// URL without userinfo or fragments")?;
    let port = u
        .port_or_known_default()
        .ok_or("Invalid webhook URL port")?;
    let host = u.host_str().ok_or("Invalid webhook URL host")?;
    let bare = host.trim_matches(['[', ']']);
    let allow_local = test_allow_local_wake();
    if let Ok(ip) = bare.parse::<std::net::IpAddr>() {
        if allow_local && ip.is_loopback() && matches!(u.scheme(), "http" | "https") {
            return Ok((u, vec![std::net::SocketAddr::new(ip, port)]));
        }
        if u.scheme() != "https" {
            return Err("Remote webhook URLs must use https://");
        }
        if !is_public_ip(ip) {
            return Err(
                "Remote webhook URL cannot target a private, loopback, or reserved IP address",
            );
        }
        return Ok((u, vec![std::net::SocketAddr::new(ip, port)]));
    }
    let clean = host.trim_end_matches('.');
    if clean.is_empty() {
        return Err("Invalid webhook hostname");
    }
    let is_local_name = clean.eq_ignore_ascii_case("localhost");
    if is_localhost_domain(host) {
        if !(allow_local && is_local_name && matches!(u.scheme(), "http" | "https")) {
            return Err("Remote webhook URL cannot target localhost");
        }
    } else if u.scheme() != "https" {
        return Err("Remote webhook URLs must use https://");
    }
    let addrs = resolver(clean.to_owned(), port)
        .await
        .map_err(|_| "Could not resolve webhook hostname")?;
    if addrs.is_empty() {
        return Err("Webhook hostname did not resolve to any address");
    }
    if is_local_name && allow_local {
        if !addrs.iter().all(|a| a.ip().is_loopback()) {
            return Err("Local test webhook resolved to a non-loopback address");
        }
    } else if !addrs.iter().all(|a| is_public_ip(a.ip())) {
        return Err("Remote webhook hostname resolved to a non-public IP address");
    }
    Ok((u, addrs))
}
async fn resolve_and_check_remote_url(
    raw: &str,
) -> std::result::Result<(reqwest::Url, Vec<std::net::SocketAddr>), &'static str> {
    resolve_and_check_remote_url_with(raw, system_resolve).await
}
pub(super) fn state_of(settings: Option<&Settings>) -> &'static str {
    if settings.is_some_and(|s| s.pending.is_some()) {
        "waiting_approval"
    } else if settings.is_none_or(|s| s.action.is_none()) {
        "not_set_up"
    } else if settings.is_some_and(|s| {
        matches!(s.last.as_deref(), Some("Test failed" | "Wake failed"))
            || s.last.as_deref().is_some_and(|l| l.starts_with("Blocked"))
    }) {
        "test_failed"
    } else {
        "ready"
    }
}
pub(crate) fn setup_hint(bot: &str, state: &str) -> Option<String> {
    if state != "not_set_up" {
        return None;
    }
    let quoted = serde_json::to_string(bot).unwrap_or_default();
    Some(format!(
        "Wake is not set up. Create an HTTPS POST webhook receiver (for a Grok Bot, a routine with a webhook trigger), then run: osminiai team wake register --bot {quoted} --url <https-webhook-url> --sign stripe"
    ))
}
pub(crate) fn status_setup_text(bot: &str, state: &str) -> Option<String> {
    let quoted = serde_json::to_string(bot).unwrap_or_default();
    match state {
        "not_set_up" => setup_hint(bot, state),
        "waiting_approval" => Some(
            "Wake is waiting for owner approval in OSminiAI. Approve it on the Team tab, then re-check with `osminiai team wake register`."
                .into(),
        ),
        "test_failed" => Some(format!(
            "Last wake test failed. Fix your webhook receiver, then run `osminiai team wake register --bot {quoted} --test` or test from OSminiAI."
        )),
        _ => None,
    }
}
pub(crate) fn verify_instructions(sign: &str, header_name: &str, secret_file: Option<&str>) -> String {
    let loc = secret_file
        .map(|p| format!(" saved in {p}"))
        .unwrap_or_default();
    match sign {
        "hmac" => format!(
            "Verify header {header_name}: format `sha256=<hex>` where hex is HMAC-SHA256 of `<raw_body>` using the secret{loc}. Deduplicate by Idempotency-Key and return 2xx within 6s."
        ),
        _ => format!(
            "Verify header {header_name}: format `t=<unix>,v1=<hex>` where v1 is hex HMAC-SHA256 of `<t>.<raw_body>` using the secret{loc}. Reject stale timestamps, deduplicate by Idempotency-Key, and return 2xx within 6s."
        ),
    }
}
fn destination_label(url: &str) -> String {
    let Ok(u) = reqwest::Url::parse(url) else {
        return String::new();
    };
    let host = u.host_str().unwrap_or_default();
    let mut out = match u.port() {
        Some(p) => format!("{host}:{p}"),
        None => host.to_owned(),
    };
    let path = u.path();
    if !path.is_empty() && path != "/" {
        out.push_str(path);
    }
    out
}
pub(crate) const STALE_WAKE_ERROR: &str = "This request changed, please check it again";

fn new_pending_nonce() -> Result<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|_| IO)?;
    Ok(hex::encode(bytes))
}

fn parse_key_hex(s: &str) -> Option<[u8; 32]> {
    let bytes = hex::decode(s.trim()).ok()?;
    bytes.try_into().ok()
}

fn wake_id_key(home: &std::path::Path) -> Option<[u8; 32]> {
    let team_dir = home.join("team");
    let key_path = team_dir.join("wake-id.key");
    if let Ok(existing) = fs::read_to_string(&key_path) {
        if let Some(k) = parse_key_hex(&existing) {
            return Some(k);
        }
    }
    fs::create_dir_all(home).ok()?;
    crate::adapters::login::private(&team_dir).ok()?;
    let mut random = [0u8; 32];
    getrandom::fill(&mut random).ok()?;
    let encoded = hex::encode(random);
    let mut tmp = tempfile::NamedTempFile::new_in(&team_dir).ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tmp.as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))
            .ok()?;
    }
    std::io::Write::write_all(&mut tmp, encoded.as_bytes()).ok()?;
    tmp.as_file().sync_all().ok()?;
    match tmp.persist_noclobber(&key_path) {
        Ok(_) => Some(random),
        Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => {
            if let Ok(existing) = fs::read_to_string(&key_path) {
                if let Some(k) = parse_key_hex(&existing) {
                    return Some(k);
                }
            }
            e.file.persist(&key_path).ok()?;
            Some(random)
        }
        Err(_) => None,
    }
}

impl PendingWake {
    pub(super) fn request_id(
        &self,
        home: &std::path::Path,
        store: &secrets::Store,
        bot: &str,
    ) -> Option<String> {
        let secret_key = wake_id_key(home)?;
        let (resolved_url, resolved_secret) = match &self.action {
            Action::Webhook {
                url_secret, secret, ..
            } => (
                store.wake(url_secret, bot, "url"),
                secret.as_deref().and_then(|n| store.wake(n, bot, "auth")),
            ),
            Action::Command { .. } => (None, None),
        };
        let payload = serde_json::to_vec(&json!([
            "pending-wake-v1",
            &self.nonce,
            self.requested_at,
            bot,
            &self.action,
            resolved_url,
            resolved_secret,
        ]))
        .ok()?;
        let key = hmac::Key::new(hmac::HMAC_SHA256, &secret_key);
        Some(hex::encode(hmac::sign(&key, &payload)))
    }
}

pub(super) fn view_status(
    home: &std::path::Path,
    store: &secrets::Store,
    bot: &str,
    settings: Option<&Settings>,
) -> Value {
    let state = state_of(settings);
    let mut row = json!({"state": state});
    if let Some(pending) = settings.and_then(|s| s.pending.as_ref()) {
        if let Some(pid) = pending.request_id(home, store, bot) {
            row["pending_id"] = json!(pid);
        }
        row["pending_at"] = json!(pending.requested_at);
        if let Action::Webhook {
            url_secret, auth, ..
        } = &pending.action
        {
            if let Some(url) = store.wake(url_secret, bot, "url") {
                row["pending_destination"] = json!(store.text(&destination_label(url)));
            }
            if let Some(sign) = auth {
                row["pending_sign"] = json!(sign);
            }
        }
    }
    row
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
fn auth_secret(a: Option<&Action>) -> Option<&str> {
    match a {
        Some(Action::Webhook { secret, .. }) => secret.as_deref(),
        _ => None,
    }
}
fn url_secret_name(a: Option<&Action>) -> Option<&str> {
    match a {
        Some(Action::Webhook { url_secret, .. }) => Some(url_secret.as_str()),
        _ => None,
    }
}
fn retire_unused(
    home: &std::path::Path,
    bot: &str,
    discard: &[Option<&Action>],
    keep: &[Option<&Action>],
) {
    let auth_prefix = format!("team-auth-{}-", host::digest(bot.as_bytes()));
    for old in discard.iter().copied().flatten() {
        if let Some(name) = auth_secret(Some(old)).filter(|n| {
            n.starts_with(&auth_prefix) && !keep.iter().any(|k| auth_secret(*k) == Some(n))
        }) {
            let _ = host::admin(home, host::Action::RemoveSecret { name: name.into() });
        }
        if let Some(name) = url_secret_name(Some(old))
            .filter(|n| generated(n, bot) && !keep.iter().any(|k| url_secret_name(*k) == Some(n)))
        {
            let _ = host::admin(home, host::Action::RemoveSecret { name: name.into() });
        }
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
                remote,
            } => {
                if !matches!(method.as_str(), "POST" | "PUT" | "PATCH")
                    || (*remote && method != "POST")
                    || store
                        .wake(url_secret, bot, "url")
                        .and_then(endpoint)
                        .filter(|u| {
                            if *remote {
                                u.scheme() == "https"
                                    || (test_allow_local_wake()
                                        && u.scheme() == "http"
                                        && secure(u))
                            } else {
                                auth.as_deref() != Some("stripe") || secure(u)
                            }
                        })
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
                remote,
            } => {
                let store = secrets::Store::load(&team.home).ok()?;
                let raw_url = store.wake(url_secret, bot, "url")?;
                let mut builder = reqwest::Client::builder()
                    .no_proxy()
                    .timeout(Duration::from_secs(6))
                    .redirect(reqwest::redirect::Policy::none());
                let url = if *remote {
                    let (url, addrs) = resolve_and_check_remote_url(raw_url).await.ok()?;
                    if let Some(domain) = url.domain() {
                        builder = builder.resolve_to_addrs(domain, &addrs);
                    }
                    url
                } else {
                    let url = endpoint(raw_url)?;
                    if auth.as_deref() == Some("stripe") && !secure(&url) {
                        return None;
                    }
                    url
                };
                let client = builder.build().ok()?;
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
        let mut run = WakeRun::start(team, bot, mid);
        run.ok = self.allowed(&team.home, bot)
            && matches!(
                tokio::time::timeout(Duration::from_secs(8), self.execute(team, bot, mid, text))
                    .await,
                Ok(Some(()))
            );
        run.ok
    }
}

// Dispatch also tracks sleeping retries. Only show the actual wake attempt in Watch.
pub(super) struct WakeRun<'a> {
    team: &'a Team,
    bot: &'a str,
    mid: &'a str,
    ok: bool,
}
impl<'a> WakeRun<'a> {
    pub(super) fn start(team: &'a Team, bot: &'a str, mid: &'a str) -> Self {
        team.waking
            .lock()
            .insert(mid.into(), (bot.into(), crate::watch::now_ms()));
        team.record(bot, "Waking up", "working", mid);
        Self {
            team,
            bot,
            mid,
            ok: false,
        }
    }
}
impl Drop for WakeRun<'_> {
    fn drop(&mut self) {
        self.team.waking.lock().remove(self.mid);
        let (message, state) = if self.ok {
            ("Wake finished", "done")
        } else {
            ("Wake failed", "error")
        };
        self.team.record(self.bot, message, state, self.mid);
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
                // A dashboard read may already have refreshed the history after
                // another process queued a wake. Dispatch guards against duplicates.
                team.refresh();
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
            if status == StatusCode::CONFLICT {
                STALE_WAKE_ERROR
            } else if status == BAD {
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
            retire_unused(
                &team.home,
                &bot,
                &[
                    old.action.as_ref(),
                    old.pending.as_ref().map(|p| &p.action),
                ],
                &[],
            );
            team.clean_files();
            team.changed.send_replace(());
            return Ok(Json(json!({"removed":bot})));
        }
        Some("approve") => {
            let expected_id = v["id"]
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or(WakeError(StatusCode::CONFLICT, STALE_WAKE_ERROR))?
                .to_owned();
            let (home, key) = (team.home.clone(), bot.clone());
            let (old_action, approved) = team
                .write(move |log| {
                    let current = log.bots.get(&key).ok_or(StatusCode::CONFLICT)?;
                    let pending = current.pending.as_ref().ok_or(StatusCode::CONFLICT)?;
                    let store = secrets::Store::load(&home).map_err(|_| IO)?;
                    let current_id = pending.request_id(&home, &store, &key).ok_or(IO)?;
                    use subtle::ConstantTimeEq;
                    if !bool::from(current_id.as_bytes().ct_eq(expected_id.as_bytes())) {
                        return Err(StatusCode::CONFLICT);
                    }
                    let approved = pending.action.clone();
                    approved
                        .validate(&store, &key)
                        .map_err(|_| StatusCode::CONFLICT)?;
                    let old_action = current.action.clone();
                    let fingerprint = approved.fingerprint(&store, &key);
                    trust(&home, &key, Some(fingerprint))?;
                    *log.register(&key)? = Settings {
                        action: Some(approved.clone()),
                        pending: None,
                        last: None,
                        at: None,
                    };
                    for m in log.messages.iter_mut().filter(|m| m.bot == key) {
                        m.wake = None;
                    }
                    Ok((old_action, approved))
                })
                .await?;
            retire_unused(
                &team.home,
                &bot,
                &[old_action.as_ref()],
                &[Some(&approved)],
            );
            team.changed.send_replace(());
            let status = if !approved.allowed(&team.home, &bot) {
                "Blocked · set up this wake again on this computer"
            } else if approved.fire(team, &bot, &id(), "Wake test").await {
                "Test succeeded"
            } else {
                "Test failed"
            };
            let key = bot.clone();
            let approved_check = approved.clone();
            let row = team
                .write(move |log| {
                    let b = log.register(&key)?;
                    if b.action.as_ref() == Some(&approved_check) {
                        b.result(status);
                    }
                    Ok(b.clone())
                })
                .await?;
            team.changed.send_replace(());
            let mut body = json!(row);
            body["wake_state"] = json!(state_of(Some(&row)));
            return Ok(Json(body));
        }
        Some("reject") => {
            let expected_id = v["id"]
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or(WakeError(StatusCode::CONFLICT, STALE_WAKE_ERROR))?
                .to_owned();
            let (home, key) = (team.home.clone(), bot.clone());
            let (rejected, row) = team
                .write(move |log| {
                    let current = log.bots.get(&key).ok_or(StatusCode::CONFLICT)?;
                    let pending = current.pending.as_ref().ok_or(StatusCode::CONFLICT)?;
                    let store = secrets::Store::load(&home).map_err(|_| IO)?;
                    let current_id = pending.request_id(&home, &store, &key).ok_or(IO)?;
                    use subtle::ConstantTimeEq;
                    if !bool::from(current_id.as_bytes().ct_eq(expected_id.as_bytes())) {
                        return Err(StatusCode::CONFLICT);
                    }
                    let b = log.register(&key)?;
                    let rejected = b.pending.take();
                    Ok((rejected, b.clone()))
                })
                .await?;
            retire_unused(
                &team.home,
                &bot,
                &[rejected.as_ref().map(|p| &p.action)],
                &[row.action.as_ref()],
            );
            team.changed.send_replace(());
            let mut body = json!(row);
            body["wake_state"] = json!(state_of(Some(&row)));
            return Ok(Json(body));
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
        retire_unused(
            &team.home,
            &bot,
            &[
                old.action.as_ref(),
                old.pending.as_ref().map(|p| &p.action),
            ],
            &[config.action.as_ref()],
        );
    }
    result.map_err(Into::into)
}

impl Team {
    fn allow_wake_register(&self, bot: &str) -> bool {
        let mut map = self.wake_limits.lock();
        if map.len() > 512 && !map.contains_key(bot) {
            let cutoff = std::time::Instant::now() - Duration::from_secs(60);
            map.retain(|_, r| {
                r.last_test.is_some_and(|t| t > cutoff)
                    || r.register_times.iter().any(|&t| t > cutoff)
            });
        }
        let now_i = std::time::Instant::now();
        let entry = map.entry(bot.to_owned()).or_default();
        entry
            .register_times
            .retain(|&t| now_i.duration_since(t) < Duration::from_secs(10));
        if entry.register_times.len() >= 10 {
            return false;
        }
        entry.register_times.push(now_i);
        true
    }
    fn allow_wake_test(&self, bot: &str) -> bool {
        let mut map = self.wake_limits.lock();
        let now_i = std::time::Instant::now();
        let entry = map.entry(bot.to_owned()).or_default();
        if entry
            .last_test
            .is_some_and(|t| now_i.duration_since(t) < Duration::from_secs(10))
        {
            return false;
        }
        entry.last_test = Some(now_i);
        true
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SelfRegisterRequest {
    bot: String,
    #[serde(default)]
    op: Option<String>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    sign: Option<String>,
    #[serde(default)]
    secret_value: Option<String>,
}

fn wake_header(sign: &str) -> &'static str {
    match sign {
        "hmac" => "X-OSminiAI-Signature",
        _ => "OSminiAI-Wake-Signature",
    }
}

pub(crate) async fn register_self(
    State(s): State<DashboardState>,
    body: std::result::Result<Json<SelfRegisterRequest>, axum::extract::rejection::JsonRejection>,
) -> std::result::Result<Json<Value>, WakeError> {
    let Json(req) = body.map_err(|_| {
        invalid("Expected a valid webhook registration request (only webhook URLs are allowed)")
    })?;
    let team = s.companion.team();
    if !valid_bot(&req.bot) {
        return Err(invalid(
            "Invalid bot name. Use 1–80 bytes without surrounding whitespace or control characters",
        ));
    }
    let store = secrets::Store::load(&team.home).map_err(|_| IO)?;
    if store.text(&req.bot) != req.bot {
        return Err(invalid("Bot name contains a stored secret"));
    }
    let bot = req.bot;
    let op = match (req.url.as_ref(), req.op.as_deref()) {
        (Some(_), None | Some("register")) => "register",
        (None, Some("test")) => "test",
        (None, None | Some("status")) => "status",
        _ => {
            return Err(invalid(
                "Specify --url to register, or omit --url to check status or run --test",
            ))
        }
    };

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

    match op {
        "status" => {
            let state = state_of(Some(&old));
            let mut resp = json!({
                "ok": true,
                "bot": bot,
                "state": state,
            });
            if let Some(last) = &old.last {
                resp["last"] = json!(last);
            }
            if let Some(setup) = status_setup_text(&bot, state) {
                resp["setup"] = json!(setup);
            }
            if let Some(Action::Webhook { auth, .. }) = old
                .pending
                .as_ref()
                .map(|p| &p.action)
                .or(old.action.as_ref())
            {
                if let Some(sign) = auth {
                    resp["sign"] = json!(sign);
                    resp["header"] = json!(wake_header(sign));
                }
            }
            Ok(Json(resp))
        }
        "test" => {
            let state = state_of(Some(&old));
            if old.pending.is_some() {
                return Ok(Json(json!({
                    "ok": true,
                    "bot": bot,
                    "state": "waiting_approval",
                    "tested": false,
                    "message": "Waiting for owner approval in OSminiAI before testing",
                    "setup": status_setup_text(&bot, "waiting_approval"),
                })));
            }
            let Some(action) = old.action.as_ref() else {
                return Ok(Json(json!({
                    "ok": true,
                    "bot": bot,
                    "state": state,
                    "tested": false,
                    "message": "Wake is not set up",
                    "setup": status_setup_text(&bot, state),
                })));
            };
            if !team.allow_wake_test(&bot) {
                return Err(WakeError(
                    StatusCode::TOO_MANY_REQUESTS,
                    "Rate limited: wait 10 seconds between remote wake tests",
                ));
            }
            let status = if !action.allowed(&team.home, &bot) {
                "Blocked · set up this wake again on this computer"
            } else if action.fire(team, &bot, &id(), "Wake test").await {
                "Test succeeded"
            } else {
                "Test failed"
            };
            let key = bot.clone();
            let row = team
                .write(move |log| {
                    let b = log.register(&key)?;
                    b.result(status);
                    Ok(b.clone())
                })
                .await?;
            team.changed.send_replace(());
            let new_state = state_of(Some(&row));
            let mut resp = json!({
                "ok": true,
                "bot": bot,
                "state": new_state,
                "tested": true,
                "last": status,
            });
            if let Some(setup) = status_setup_text(&bot, new_state) {
                resp["setup"] = json!(setup);
            }
            Ok(Json(resp))
        }
        "register" => {
            if !team.allow_wake_register(&bot) {
                return Err(WakeError(
                    StatusCode::TOO_MANY_REQUESTS,
                    "Rate limited: too many registration attempts; wait a few seconds",
                ));
            }
            let raw_url = req.url.unwrap_or_default();
            let sign = req.sign.unwrap_or_else(|| "stripe".into());
            if !matches!(sign.as_str(), "stripe" | "hmac") {
                return Err(invalid("Unsupported signing mode. Use stripe or hmac"));
            }
            if let Some(sv) = &req.secret_value {
                if sv.is_empty() || sv.len() > 4096 || sv.contains(['\0', '\r', '\n']) {
                    return Err(invalid("Invalid wake secret value"));
                }
            }
            resolve_and_check_remote_url(&raw_url)
                .await
                .map_err(invalid)?;

            team.refresh();
            let store = secrets::Store::load(&team.home).map_err(|_| IO)?;
            let old = team
                .log
                .lock()
                .as_ref()
                .ok_or(IO)?
                .bots
                .get(&bot)
                .cloned()
                .unwrap_or_default();

            let matches_existing = |a: Option<&Action>| -> Option<String> {
                let Some(Action::Webhook {
                    url_secret,
                    method,
                    auth,
                    secret,
                    header,
                    ..
                }) = a
                else {
                    return None;
                };
                if method != "POST" || header.is_some() {
                    return None;
                }
                if store.wake(url_secret, &bot, "url") != Some(raw_url.as_str()) {
                    return None;
                }
                if auth.as_deref() != Some(sign.as_str()) {
                    return None;
                }
                let existing_secret = secret
                    .as_deref()
                    .and_then(|n| store.wake(n, &bot, "auth"))?;
                if let Some(sv) = req.secret_value.as_deref() {
                    use subtle::ConstantTimeEq;
                    if !bool::from(existing_secret.as_bytes().ct_eq(sv.as_bytes())) {
                        return None;
                    }
                }
                Some(sign.clone())
            };
            if old.pending.is_none() {
                if let Some(existing_sign) = matches_existing(old.action.as_ref()) {
                    let state = state_of(Some(&old));
                    let header = wake_header(&existing_sign);
                    return Ok(Json(json!({
                        "ok": true,
                        "bot": bot,
                        "state": state,
                        "already_registered": true,
                        "message": "Already registered",
                        "sign": existing_sign,
                        "header": header,
                        "verify": verify_instructions(&existing_sign, header, None),
                    })));
                }
            }
            if let Some(existing_sign) = matches_existing(old.pending.as_ref().map(|p| &p.action)) {
                let header = wake_header(&existing_sign);
                return Ok(Json(json!({
                    "ok": true,
                    "bot": bot,
                    "state": "waiting_approval",
                    "already_registered": true,
                    "message": "Already registered and waiting for owner approval in OSminiAI",
                    "sign": existing_sign,
                    "header": header,
                    "verify": verify_instructions(&existing_sign, header, None),
                })));
            }

            let (secret_val, generated_secret) = match req.secret_value {
                Some(sv) => (sv, false),
                None => {
                    let mut bytes = [0u8; 32];
                    getrandom::fill(&mut bytes).map_err(|_| IO)?;
                    (format!("whsec_{}", hex::encode(bytes)), true)
                }
            };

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
            let digest = host::digest(bot.as_bytes());
            let url_name = format!("team-url-{digest}-{}", Uuid::new_v4().simple());
            host::admin(
                &team.home,
                host::Action::Secret {
                    name: url_name.clone(),
                    kind: "wake".into(),
                    target: bot.clone(),
                    key: "url".into(),
                    value: raw_url,
                },
            )
            .map_err(|_| IO)?;
            fresh.names.push(url_name.clone());

            let auth_name = format!("team-auth-{digest}-{}", Uuid::new_v4().simple());
            host::admin(
                &team.home,
                host::Action::Secret {
                    name: auth_name.clone(),
                    kind: "wake".into(),
                    target: bot.clone(),
                    key: "auth".into(),
                    value: secret_val.clone(),
                },
            )
            .map_err(|_| IO)?;
            fresh.names.push(auth_name.clone());

            let pending_action = Action::Webhook {
                url_secret: url_name,
                method: "POST".into(),
                auth: Some(sign.clone()),
                secret: Some(auth_name),
                header: None,
                remote: true,
            };
            let key = bot.clone();
            let pending_save = PendingWake {
                nonce: new_pending_nonce()?,
                action: pending_action,
                requested_at: now(),
            };
            let (previous_pending, active_action) = team
                .write(move |log| {
                    let b = log.register(&key)?;
                    let prev = b.pending.take();
                    b.pending = Some(pending_save);
                    Ok((prev, b.action.clone()))
                })
                .await?;
            fresh.names.clear();
            if let Some(prev) = previous_pending {
                retire_unused(
                    &team.home,
                    &bot,
                    &[Some(&prev.action)],
                    &[active_action.as_ref()],
                );
            }
            team.changed.send_replace(());
            let header = wake_header(&sign);
            let mut resp = json!({
                "ok": true,
                "bot": bot,
                "state": "waiting_approval",
                "already_registered": false,
                "message": "Registered and waiting for owner approval in OSminiAI",
                "sign": sign,
                "header": header,
                "verify": verify_instructions(&sign, header, None),
            });
            if generated_secret {
                resp["secret"] = json!(secret_val);
            }
            Ok(Json(resp))
        }
        _ => unreachable!(),
    }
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
            signin: crate::signin_stream::SignInManager::new(),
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

    fn isolated_wake_test() -> bool {
        if std::env::var_os("OSMINIAI_WAKE_TEST_CHILD").is_some() {
            return true;
        }
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("--exact")
            .arg(std::thread::current().name().unwrap())
            .env("OSMINIAI_WAKE_TEST_CHILD", "1")
            .env("OSMINIAI_TEST_ALLOW_LOCAL_WAKE", "1")
            .status()
            .unwrap();
        assert!(status.success());
        false
    }

    #[test]
    fn test_override_guard_requires_debug_and_env() {
        // Without OSMINIAI_TEST_ALLOW_LOCAL_WAKE=1, the override is always disabled.
        if std::env::var_os("OSMINIAI_TEST_ALLOW_LOCAL_WAKE").is_none() {
            assert!(!test_allow_local_wake());
        }
        // In release builds, cfg!(debug_assertions) is false so it can never return true.
        assert_eq!(
            test_allow_local_wake(),
            cfg!(debug_assertions)
                && std::env::var("OSMINIAI_TEST_ALLOW_LOCAL_WAKE").as_deref() == Ok("1")
        );
    }

    #[tokio::test]
    async fn ssrf_rules_reject_private_local_and_invalid_urls() {
        let public_dns = |_host: String, port: u16| async move {
            Ok(vec![std::net::SocketAddr::new(
                "93.184.216.34".parse().unwrap(),
                port,
            )])
        };
        assert!(resolve_and_check_remote_url_with(
            "https://hooks.example.com/wake",
            public_dns
        )
        .await
        .is_ok());

        for bad_url in [
            "http://hooks.example.com/wake",
            "https://user:pass@hooks.example.com/wake",
            "https://user@hooks.example.com/wake",
            "https://hooks.example.com/wake#frag",
            "https://localhost/wake",
            "https://localhost./wake",
            "https://sub.localhost/wake",
            "https://sub.localhost./wake",
            "http://127.0.0.1/wake",
            "https://127.0.0.1/wake",
            "https://127.1.2.3/wake",
            "https://0.0.0.0/wake",
            "https://10.0.0.1/wake",
            "https://172.16.0.1/wake",
            "https://172.31.255.254/wake",
            "https://192.168.1.1/wake",
            "https://100.64.0.1/wake",
            "https://100.127.255.254/wake",
            "https://169.254.169.254/latest/meta-data",
            "https://192.0.2.1/wake",
            "https://198.18.0.1/wake",
            "https://198.51.100.1/wake",
            "https://203.0.113.1/wake",
            "https://224.0.0.1/wake",
            "https://255.255.255.255/wake",
            "https://[::1]/wake",
            "https://[::]/wake",
            "https://[fc00::1]/wake",
            "https://[fd12::1]/wake",
            "https://[fe80::1]/wake",
            "https://[ff02::1]/wake",
            "https://[2001:db8::1]/wake",
            "https://[::ffff:127.0.0.1]/wake",
            "https://[::ffff:10.0.0.1]/wake",
            "https://[::ffff:169.254.169.254]/wake",
            "https://[::127.0.0.1]/wake",
            "https://[64:ff9b::10.0.0.1]/wake",
            "https://[64:ff9b::169.254.169.254]/wake",
            "https://[64:ff9b::127.0.0.1]/wake",
        ] {
            assert!(
                resolve_and_check_remote_url_with(bad_url, public_dns)
                    .await
                    .is_err(),
                "expected SSRF rejection for {bad_url}"
            );
        }

        // Public IP literals outside reserved ranges pass.
        for good_ip in [
            "https://93.184.216.34/wake",
            "https://100.63.255.255/wake",
            "https://172.32.0.1/wake",
            "https://[2606:4700:4700::1111]/wake",
        ] {
            assert!(
                resolve_and_check_remote_url_with(good_ip, public_dns)
                    .await
                    .is_ok(),
                "expected public IP {good_ip} to be allowed"
            );
        }

        // Hostname resolving to any private or loopback address is rejected (including mixed public+private).
        for resolved in [
            vec!["127.0.0.1".parse().unwrap()],
            vec!["10.0.0.1".parse().unwrap()],
            vec!["169.254.169.254".parse().unwrap()],
            vec!["100.64.0.1".parse().unwrap()],
            vec!["fc00::1".parse().unwrap()],
            vec!["fe80::1".parse().unwrap()],
            vec![
                "93.184.216.34".parse().unwrap(),
                "192.168.1.1".parse().unwrap(),
            ],
        ] {
            let res = resolve_and_check_remote_url_with("https://rebind.example.com/wake", |_, p| {
                let addrs: Vec<_> = resolved
                    .iter()
                    .map(|ip| std::net::SocketAddr::new(*ip, p))
                    .collect();
                async move { Ok(addrs) }
            })
            .await;
            assert!(res.is_err(), "expected DNS rejection for {resolved:?}");
        }
    }

    #[tokio::test]
    async fn remote_registration_approval_redirect_and_rate_limit() {
        if !isolated_wake_test() {
            return;
        }
        use axum::{http::HeaderMap, routing::post, Router};
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            Arc,
        };

        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().to_owned();
        let s = super::super::tests::state(&home).await;

        let hits = Arc::new(AtomicUsize::new(0));
        let redirect_hits = Arc::new(AtomicUsize::new(0));
        let last_sig = Arc::new(parking_lot::Mutex::new(String::new()));
        let last_idem = Arc::new(parking_lot::Mutex::new(String::new()));

        let hits_c = hits.clone();
        let sig_c = last_sig.clone();
        let idem_c = last_idem.clone();
        let r_hits_c = redirect_hits.clone();
        let app = Router::new()
            .route(
                "/hook",
                post(move |headers: HeaderMap, body: axum::body::Bytes| {
                    let hits_c = hits_c.clone();
                    let sig_c = sig_c.clone();
                    let idem_c = idem_c.clone();
                    async move {
                        hits_c.fetch_add(1, Ordering::SeqCst);
                        *sig_c.lock() = headers
                            .get("OSminiAI-Wake-Signature")
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or_default()
                            .to_owned();
                        *idem_c.lock() = headers
                            .get("Idempotency-Key")
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or_default()
                            .to_owned();
                        assert!(!body.is_empty());
                        StatusCode::OK
                    }
                }),
            )
            .route(
                "/redirect",
                post(move || {
                    let r_hits_c = r_hits_c.clone();
                    async move {
                        r_hits_c.fetch_add(1, Ordering::SeqCst);
                        (
                            StatusCode::FOUND,
                            [(header::LOCATION, "/hook")],
                            "redirecting",
                        )
                    }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let hook_url = format!("http://127.0.0.1:{}/hook", addr.port());
        let redir_url = format!("http://127.0.0.1:{}/redirect", addr.port());

        // Remote endpoint rejects commands and url_secret.
        for bad_json in [
            json!({"bot":"Bot1","kind":"command","argv":["sh"]}),
            json!({"bot":"Bot1","url":hook_url,"url_secret":"existing"}),
            json!({"bot":"Bot1","url":"http://10.0.0.1/hook"}),
        ] {
            let bytes = axum::body::Bytes::from(bad_json.to_string());
            let req = axum::http::Request::builder()
                .method("POST")
                .header("content-type", "application/json")
                .body(axum::body::Body::from(bytes))
                .unwrap();
            let extracted = <Json<SelfRegisterRequest> as axum::extract::FromRequest<
                DashboardState,
            >>::from_request(req, &s)
            .await;
            if let Ok(json_req) = extracted {
                assert!(register_self(State(s.clone()), Ok(json_req)).await.is_err());
            }
        }

        // Register creates pending, generates secret once, sends NOTHING before approval.
        let bot = "RemoteBot";
        let reg: SelfRegisterRequest = serde_json::from_value(json!({
            "bot": bot,
            "url": hook_url,
            "sign": "stripe"
        }))
        .unwrap();
        let Json(resp) = register_self(State(s.clone()), Ok(Json(reg))).await.unwrap();
        assert_eq!(resp["state"], "waiting_approval");
        assert_eq!(resp["already_registered"], false);
        let generated_secret = resp["secret"].as_str().unwrap().to_owned();
        assert!(generated_secret.starts_with("whsec_"));
        assert_eq!(hits.load(Ordering::SeqCst), 0);

        // Secret never appears in show, view, status, or history.json.
        let Json(shown) = apply(State(s.clone()), Json(json!({"op":"show","bot":bot})))
            .await
            .unwrap();
        assert!(!shown.to_string().contains(&generated_secret));
        let Json(viewed) = view(State(s.clone())).await.unwrap();
        assert!(!viewed.to_string().contains(&generated_secret));
        assert_eq!(viewed["wake_status"][bot]["state"], "waiting_approval");
        assert_eq!(
            viewed["wake_status"][bot]["pending_destination"],
            format!("127.0.0.1:{}/hook", addr.port())
        );
        let first_id = viewed["wake_status"][bot]["pending_id"]
            .as_str()
            .unwrap()
            .to_owned();
        assert_eq!(first_id.len(), 64);
        assert!(!first_id.contains(&generated_secret) && !first_id.contains(&hook_url));
        assert!(!fs::read_to_string(home.join("team/history.json"))
            .unwrap()
            .contains(&generated_secret));

        // Same pending URL returns already_registered without secret, and keeps its pending_id.
        let reg_again: SelfRegisterRequest =
            serde_json::from_value(json!({"bot": bot, "url": hook_url})).unwrap();
        let Json(resp2) = register_self(State(s.clone()), Ok(Json(reg_again)))
            .await
            .unwrap();
        assert_eq!(resp2["already_registered"], true);
        assert!(resp2.get("secret").is_none());
        let Json(viewed2) = view(State(s.clone())).await.unwrap();
        assert_eq!(viewed2["wake_status"][bot]["pending_id"], first_id);

        // Remote test before approval does not hit the webhook.
        let test_req: SelfRegisterRequest =
            serde_json::from_value(json!({"bot": bot, "op": "test"})).unwrap();
        let Json(t_resp) = register_self(State(s.clone()), Ok(Json(test_req)))
            .await
            .unwrap();
        assert_eq!(t_resp["state"], "waiting_approval");
        assert_eq!(t_resp["tested"], false);
        assert_eq!(hits.load(Ordering::SeqCst), 0);

        // Reject with current id discards pending and cleans up pending secrets.
        let Json(rej) = apply(
            State(s.clone()),
            Json(json!({"op":"reject","bot":bot,"id":first_id})),
        )
        .await
        .unwrap();
        assert_eq!(rej["wake_state"], "not_set_up");
        assert_eq!(hits.load(Ordering::SeqCst), 0);
        assert!(secrets::Store::load(&home).unwrap().names().is_empty());

        // Register again (same URL after reject) gets a DIFFERENT id; approve activates wake and auto-tests.
        let reg3: SelfRegisterRequest =
            serde_json::from_value(json!({"bot": bot, "url": hook_url})).unwrap();
        let Json(r3) = register_self(State(s.clone()), Ok(Json(reg3)))
            .await
            .unwrap();
        let sec3 = r3["secret"].as_str().unwrap().to_owned();
        let third_id = view(State(s.clone())).await.unwrap().0["wake_status"][bot]["pending_id"]
            .as_str()
            .unwrap()
            .to_owned();
        assert_ne!(third_id, first_id);
        let Json(app_resp) = apply(
            State(s.clone()),
            Json(json!({"op":"approve","bot":bot,"id":third_id})),
        )
        .await
        .unwrap();
        assert_eq!(app_resp["wake_state"], "ready");
        assert_eq!(app_resp["last"], "Test succeeded");
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        assert!(last_sig.lock().starts_with("t="));
        assert!(!last_idem.lock().is_empty());

        // Same URL after approval returns already_registered without rotating secret.
        let reg_same: SelfRegisterRequest =
            serde_json::from_value(json!({"bot": bot, "url": hook_url})).unwrap();
        let Json(same_resp) = register_self(State(s.clone()), Ok(Json(reg_same)))
            .await
            .unwrap();
        assert_eq!(same_resp["already_registered"], true);
        assert_eq!(same_resp["state"], "ready");
        assert!(same_resp.get("secret").is_none());
        assert!(!view(State(s.clone()))
            .await
            .unwrap()
            .0
            .to_string()
            .contains(&sec3));

        // Registering a different URL stores pending replacement without replacing active wake!
        let reg_new: SelfRegisterRequest =
            serde_json::from_value(json!({"bot": bot, "url": redir_url})).unwrap();
        let Json(new_resp) = register_self(State(s.clone()), Ok(Json(reg_new)))
            .await
            .unwrap();
        assert_eq!(new_resp["state"], "waiting_approval");
        assert_eq!(redirect_hits.load(Ordering::SeqCst), 0);
        // Active wake still points to hook_url and keeps working until approved!
        let Json(old_test) = apply(State(s.clone()), Json(json!({"op":"test","bot":bot})))
            .await
            .unwrap();
        assert_eq!(old_test["last"], "Test succeeded");
        assert_eq!(hits.load(Ordering::SeqCst), 2);
        assert_eq!(redirect_hits.load(Ordering::SeqCst), 0);

        // Approving the redirect URL runs auto-test, does NOT follow 302, and marks test_failed.
        let redir_id = view(State(s.clone())).await.unwrap().0["wake_status"][bot]["pending_id"]
            .as_str()
            .unwrap()
            .to_owned();
        assert_ne!(redir_id, third_id);
        let Json(app_redir) = apply(
            State(s.clone()),
            Json(json!({"op":"approve","bot":bot,"id":redir_id})),
        )
        .await
        .unwrap();
        assert_eq!(redirect_hits.load(Ordering::SeqCst), 1);
        assert_eq!(hits.load(Ordering::SeqCst), 2);
        assert_eq!(app_redir["wake_state"], "test_failed");
        assert_eq!(app_redir["last"], "Test failed");

        // Remote test rate limit (at most once per 10s per bot).
        let t1: SelfRegisterRequest =
            serde_json::from_value(json!({"bot": bot, "op": "test"})).unwrap();
        assert!(register_self(State(s.clone()), Ok(Json(t1))).await.is_ok());
        let t2: SelfRegisterRequest =
            serde_json::from_value(json!({"bot": bot, "op": "test"})).unwrap();
        let err = register_self(State(s.clone()), Ok(Json(t2)))
            .await
            .unwrap_err();
        assert_eq!(err.0, StatusCode::TOO_MANY_REQUESTS);

        server.abort();
    }

    #[tokio::test]
    async fn approval_and_rejection_bind_to_exact_pending_request_and_handle_legacy() {
        if !isolated_wake_test() {
            return;
        }
        use axum::{response::IntoResponse, routing::post, Router};
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            Arc,
        };

        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().to_owned();

        let hits_a = Arc::new(AtomicUsize::new(0));
        let hits_b = Arc::new(AtomicUsize::new(0));
        let ha = hits_a.clone();
        let hb = hits_b.clone();
        let app = Router::new()
            .route(
                "/good",
                post(move || {
                    let ha = ha.clone();
                    async move {
                        ha.fetch_add(1, Ordering::SeqCst);
                        StatusCode::OK
                    }
                }),
            )
            .route(
                "/swapped",
                post(move || {
                    let hb = hb.clone();
                    async move {
                        hb.fetch_add(1, Ordering::SeqCst);
                        StatusCode::OK
                    }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let good_url = format!("http://127.0.0.1:{port}/good");
        let swapped_url = format!("http://127.0.0.1:{port}/swapped");

        // 1. Backwards-compatible deserialization of a b57f369 pending request (no `nonce` field).
        let legacy_bot = "LegacyBot";
        let url_name = format!("team-url-{}-legacy", host::digest(legacy_bot.as_bytes()));
        let auth_name = format!("team-auth-{}-legacy", host::digest(legacy_bot.as_bytes()));
        host::admin(
            &home,
            host::Action::Secret {
                name: url_name.clone(),
                kind: "wake".into(),
                target: legacy_bot.into(),
                key: "url".into(),
                value: good_url.clone(),
            },
        )
        .unwrap();
        host::admin(
            &home,
            host::Action::Secret {
                name: auth_name.clone(),
                kind: "wake".into(),
                target: legacy_bot.into(),
                key: "auth".into(),
                value: "whsec_legacy_secret_value_12345".into(),
            },
        )
        .unwrap();
        fs::create_dir_all(home.join("team")).unwrap();
        let legacy_history = json!({
            "all": false,
            "routes": {},
            "token": null,
            "address": null,
            "bots": {
                legacy_bot: {
                    "action": null,
                    "pending": {
                        "action": {
                            "kind": "webhook",
                            "url_secret": url_name,
                            "method": "POST",
                            "auth": "stripe",
                            "secret": auth_name,
                            "header": null,
                            "remote": true
                        },
                        "requested_at": 1700000001u64
                    },
                    "last": null,
                    "at": null
                }
            },
            "posts": [],
            "messages": []
        });
        fs::write(home.join("team/history.json"), legacy_history.to_string()).unwrap();

        let s = super::super::tests::state(&home).await;
        let legacy_id_1 = view(State(s.clone())).await.unwrap().0["wake_status"][legacy_bot]["pending_id"]
            .as_str()
            .unwrap()
            .to_owned();
        let legacy_id_2 = view(State(s.clone())).await.unwrap().0["wake_status"][legacy_bot]["pending_id"]
            .as_str()
            .unwrap()
            .to_owned();
        assert_eq!(legacy_id_1.len(), 64);
        assert_eq!(legacy_id_1, legacy_id_2, "legacy pending_id must be stable");
        assert!(!legacy_id_1.contains("whsec_legacy"));

        // Missing id is refused with 409 and exact message for both approve and reject.
        for op in ["approve", "reject"] {
            let err = apply(State(s.clone()), Json(json!({"op": op, "bot": legacy_bot})))
                .await
                .unwrap_err();
            assert_eq!(err.0, StatusCode::CONFLICT);
            assert!(err.1.contains("This request changed, please check it again"));
            let resp = err.into_response();
            assert_eq!(resp.status(), StatusCode::CONFLICT);
        }
        assert_eq!(hits_a.load(Ordering::SeqCst), 0);

        // Legacy pending request can be approved with its stable id.
        let Json(legacy_ok) = apply(
            State(s.clone()),
            Json(json!({"op": "approve", "bot": legacy_bot, "id": legacy_id_1})),
        )
        .await
        .unwrap();
        assert_eq!(legacy_ok["wake_state"], "ready");
        assert_eq!(hits_a.load(Ordering::SeqCst), 1);

        // 2. Active wake + swapped pending request: stale/wrong/missing/other-bot ids refused with NO side effects.
        let bot = "GuardedBot";
        let other_bot = "OtherBot";

        // Register and approve initial good_url on GuardedBot so an active wake exists.
        let reg_init: SelfRegisterRequest = serde_json::from_value(json!({
            "bot": bot,
            "url": good_url,
            "sign": "stripe",
            "secret_value": "sec_initial_1"
        }))
        .unwrap();
        let _ = register_self(State(s.clone()), Ok(Json(reg_init))).await.unwrap();
        let init_id = view(State(s.clone())).await.unwrap().0["wake_status"][bot]["pending_id"]
            .as_str()
            .unwrap()
            .to_owned();
        let _ = apply(
            State(s.clone()),
            Json(json!({"op": "approve", "bot": bot, "id": init_id})),
        )
        .await
        .unwrap();
        assert_eq!(hits_a.load(Ordering::SeqCst), 2);

        // Using the already-approved (stale) init_id when no pending exists is refused with 409.
        for op in ["approve", "reject"] {
            let err = apply(
                State(s.clone()),
                Json(json!({"op": op, "bot": bot, "id": init_id})),
            )
            .await
            .unwrap_err();
            assert_eq!(err.0, StatusCode::CONFLICT);
            assert_eq!(err.1, "This request changed, please check it again");
        }

        // Owner views pending request #1 (good_url?v=1), then token holder swaps to swapped_url before click!
        let good_v1 = format!("{good_url}?v=1");
        let r_v1: SelfRegisterRequest = serde_json::from_value(json!({
            "bot": bot,
            "url": good_v1,
            "sign": "stripe",
            "secret_value": "sec_v1"
        }))
        .unwrap();
        let _ = register_self(State(s.clone()), Ok(Json(r_v1))).await.unwrap();
        let seen_id = view(State(s.clone())).await.unwrap().0["wake_status"][bot]["pending_id"]
            .as_str()
            .unwrap()
            .to_owned();

        // Also register a valid pending request on OtherBot to test cross-bot id rejection.
        let r_other: SelfRegisterRequest = serde_json::from_value(json!({
            "bot": other_bot,
            "url": good_url,
            "sign": "stripe"
        }))
        .unwrap();
        let _ = register_self(State(s.clone()), Ok(Json(r_other))).await.unwrap();
        let other_bot_id = view(State(s.clone())).await.unwrap().0["wake_status"][other_bot]["pending_id"]
            .as_str()
            .unwrap()
            .to_owned();
        assert_ne!(seen_id, other_bot_id);

        // Token holder swaps GuardedBot's pending destination to swapped_url!
        let r_swap: SelfRegisterRequest = serde_json::from_value(json!({
            "bot": bot,
            "url": swapped_url,
            "sign": "stripe",
            "secret_value": "sec_swapped"
        }))
        .unwrap();
        let _ = register_self(State(s.clone()), Ok(Json(r_swap))).await.unwrap();
        let swapped_id = view(State(s.clone())).await.unwrap().0["wake_status"][bot]["pending_id"]
            .as_str()
            .unwrap()
            .to_owned();
        assert_ne!(seen_id, swapped_id);

        // Snapshot trust, secrets, and history before trying refused operations.
        let trust_before = trusted(&home);
        let secrets_before: Vec<String> = secrets::Store::load(&home)
            .unwrap()
            .names()
            .into_iter()
            .cloned()
            .collect();
        let history_before = fs::read_to_string(home.join("team/history.json")).unwrap();

        for op in ["approve", "reject"] {
            for bad_payload in [
                json!({"op": op, "bot": bot}),
                json!({"op": op, "bot": bot, "id": ""}),
                json!({"op": op, "bot": bot, "id": 123}),
                json!({"op": op, "bot": bot, "id": seen_id}),
                json!({"op": op, "bot": bot, "id": other_bot_id}),
                json!({"op": op, "bot": bot, "id": "0".repeat(64)}),
            ] {
                let err = apply(State(s.clone()), Json(bad_payload.clone()))
                    .await
                    .unwrap_err();
                assert_eq!(err.0, StatusCode::CONFLICT, "failed on {bad_payload}");
                assert_eq!(err.1, "This request changed, please check it again");
            }
        }

        // Verify ZERO side effects after all refused approve/reject calls:
        assert_eq!(hits_a.load(Ordering::SeqCst), 2, "no test webhook sent");
        assert_eq!(hits_b.load(Ordering::SeqCst), 0, "swapped URL never contacted");
        assert_eq!(trusted(&home), trust_before, "trust unchanged");
        let secrets_after: Vec<String> = secrets::Store::load(&home)
            .unwrap()
            .names()
            .into_iter()
            .cloned()
            .collect();
        assert_eq!(secrets_after, secrets_before, "no secrets deleted or added");
        assert_eq!(
            fs::read_to_string(home.join("team/history.json")).unwrap(),
            history_before,
            "history unchanged"
        );
        // Active wake still points to good_url!
        let active_action = s
            .companion
            .team()
            .log
            .lock()
            .as_ref()
            .unwrap()
            .bots[bot]
            .action
            .clone()
            .unwrap();
        assert!(active_action.allowed(&home, bot));

        // 3. Returning to the exact same URL & secret after replacement STILL gets a different id!
        let r_v1_again: SelfRegisterRequest = serde_json::from_value(json!({
            "bot": bot,
            "url": good_v1,
            "sign": "stripe",
            "secret_value": "sec_v1"
        }))
        .unwrap();
        let _ = register_self(State(s.clone()), Ok(Json(r_v1_again))).await.unwrap();
        let returned_id = view(State(s.clone())).await.unwrap().0["wake_status"][bot]["pending_id"]
            .as_str()
            .unwrap()
            .to_owned();
        assert_ne!(returned_id, seen_id, "replaced request returning to same URL must get new id");
        assert_ne!(returned_id, swapped_id);

        // 4. Changing signing settings (sign mode OR signing secret) on the SAME URL yields a different id!
        let r_hmac: SelfRegisterRequest = serde_json::from_value(json!({
            "bot": bot,
            "url": good_v1,
            "sign": "hmac",
            "secret_value": "sec_v1"
        }))
        .unwrap();
        let Json(hmac_resp) = register_self(State(s.clone()), Ok(Json(r_hmac)))
            .await
            .unwrap();
        assert_eq!(hmac_resp["already_registered"], false);
        let hmac_id = view(State(s.clone())).await.unwrap().0["wake_status"][bot]["pending_id"]
            .as_str()
            .unwrap()
            .to_owned();
        assert_ne!(hmac_id, returned_id, "changing sign mode must yield different id");

        let r_new_secret: SelfRegisterRequest = serde_json::from_value(json!({
            "bot": bot,
            "url": good_v1,
            "sign": "hmac",
            "secret_value": "sec_v2_different"
        }))
        .unwrap();
        let Json(sec_resp) = register_self(State(s.clone()), Ok(Json(r_new_secret)))
            .await
            .unwrap();
        assert_eq!(sec_resp["already_registered"], false);
        let new_sec_id = view(State(s.clone())).await.unwrap().0["wake_status"][bot]["pending_id"]
            .as_str()
            .unwrap()
            .to_owned();
        assert_ne!(new_sec_id, hmac_id, "changing signing secret must yield different id");

        // Stale hmac_id is refused; new_sec_id rejects cleanly!
        assert_eq!(
            apply(
                State(s.clone()),
                Json(json!({"op": "reject", "bot": bot, "id": hmac_id})),
            )
            .await
            .unwrap_err()
            .0,
            StatusCode::CONFLICT
        );
        let Json(rej_ok) = apply(
            State(s.clone()),
            Json(json!({"op": "reject", "bot": bot, "id": new_sec_id})),
        )
        .await
        .unwrap();
        assert_eq!(rej_ok["wake_state"], "ready"); // original approved wake remains ready!

        server.abort();
    }

    #[test]
    fn ui_captures_pending_id_in_all_three_approval_controls() {
        let ui = include_str!("../../ui.html");
        assert!(ui.contains("teamPost(\"/wake\", { op, bot, id })"));
        assert!(ui.contains("This request changed, please check it again"));
        assert_eq!(
            ui.matches("decideWake(bot, \"approve\", pendingId, approve)").count()
                + ui.matches("decideWake(bot,\"approve\",pendingId,approve)").count(),
            3,
            "all 3 Approve buttons in ui.html must pass captured pendingId"
        );
        assert_eq!(
            ui.matches("decideWake(bot, \"reject\", pendingId, reject)").count()
                + ui.matches("decideWake(bot,\"reject\",pendingId,reject)").count(),
            3,
            "all 3 Reject buttons in ui.html must pass captured pendingId"
        );
    }
}
