use super::CompanionHub;
use crate::dashboard::{self, DashboardState};
use axum::{
    extract::{DefaultBodyLimit, Request, State},
    http::{header, HeaderMap, Method, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    net::{Ipv4Addr, UdpSocket},
    process::{Command, Stdio},
    sync::OnceLock,
    time::{Duration, Instant},
};
use subtle::ConstantTimeEq;
use tokio::{
    net::TcpListener,
    sync::{watch, Mutex},
    task::JoinHandle,
};

#[derive(Default)]
pub(crate) struct RemoteListener {
    state: Mutex<ListenerState>,
    port: std::sync::atomic::AtomicU16,
    relay: OnceLock<(reqwest::Url, String)>,
}

#[derive(Default)]
struct ListenerState {
    helper: super::tailnet::Helper,
    mapping: Option<super::upnp::Mapping>,
    running: Option<Running>,
    error: Option<String>,
}

struct Running {
    port: u16,
    stop: watch::Sender<bool>,
    task: JoinHandle<()>,
}

impl ListenerState {
    async fn stop(&mut self) {
        self.helper = Default::default();
        if let Some(mapping) = self.mapping.take() {
            let _ = tokio::time::timeout(Duration::from_secs(1), mapping.stop()).await;
        }
        if let Some(mut server) = self.running.take() {
            let _ = server.stop.send(true);
            if tokio::time::timeout(Duration::from_millis(1500), &mut server.task)
                .await
                .is_err()
            {
                server.task.abort();
            }
        }
    }
}

#[derive(Default, Deserialize)]
struct Change {
    upnp: Option<bool>,
    enabled: Option<bool>,
    #[serde(default)]
    rotate_token: bool,
}

impl RemoteListener {
    pub(crate) async fn start(&self, state: DashboardState) {
        if let (Ok(url), Ok(token)) = (
            std::env::var("OSMINIAI_COMPANION_RELAY_URL"),
            std::env::var("OSMINIAI_TOKEN"),
        ) {
            if let Ok(url) = reqwest::Url::parse(&format!(
                "{}/api/companion/status",
                url.trim_end_matches('/')
            )) {
                if !token.trim().is_empty() {
                    let _ = self.relay.set((url, token));
                }
            }
        }
        if state.companion.prefs().remote_enabled {
            self.configure(state.clone(), Some(Change::default())).await;
        }
        state.companion.team().recover();
    }

    pub(crate) async fn stop(&self) {
        self.state.lock().await.stop().await;
    }

    pub(super) fn relay(&self, main_port: u16, input: Value) {
        let Some((url, token)) = self.relay.get().cloned() else {
            return;
        };
        let remote_port = self.port.load(std::sync::atomic::Ordering::Relaxed);
        tokio::spawn(async move {
            let Ok(client) = reqwest::Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(2))
                .build()
            else {
                return;
            };
            let _ = tokio::time::timeout(Duration::from_secs(2), async {
                let Some(port) = url.port_or_known_default() else {
                    return;
                };
                let Some(host) = url.host_str() else { return };
                if let Ok(mut addrs) =
                    tokio::net::lookup_host((host.trim_matches(['[', ']']), port)).await
                {
                    if addrs.any(|addr| {
                        (port == main_port || port == remote_port)
                            && (addr.ip().is_loopback()
                                || std::net::UdpSocket::bind((addr.ip(), 0)).is_ok())
                    }) {
                        return;
                    }
                }
                let _ = client
                    .post(url)
                    .bearer_auth(token)
                    .json(&input)
                    .send()
                    .await;
            })
            .await;
        });
    }

    pub(super) async fn tailnet(&self, action: &str) -> Value {
        self.state.lock().await.helper.update(self.port(), action)
    }
    pub(crate) fn port(&self) -> u16 {
        self.port.load(std::sync::atomic::Ordering::Relaxed)
    }
    pub(super) async fn invite(&self, state: DashboardState) -> Option<Vec<String>> {
        if self.port() == 0 {
            self.configure(
                state,
                Some(Change {
                    enabled: Some(true),
                    upnp: Some(false),
                    rotate_token: false,
                }),
            )
            .await;
        }
        let port = self.port();
        if port == 0 {
            return None;
        }
        let (ts, lan) = tokio::task::spawn_blocking(addresses).await.ok()?;
        let mut ips = match std::env::var("OSMINIAI_FEED_BIND")
            .ok()
            .and_then(|v| v.parse::<std::net::IpAddr>().ok())
            .filter(|ip| !ip.is_unspecified())
        {
            Some(ip) => vec![ip],
            None => [ts, lan].into_iter().flatten().map(Into::into).collect(),
        };
        super::tailnet::append(&mut ips, self.tailnet("status").await);
        Some(
            ips.into_iter()
                .filter(phone_address)
                .map(|ip| format!("http://{}", std::net::SocketAddr::new(ip, port)))
                .collect(),
        )
    }
    async fn configure(&self, state: DashboardState, change: Option<Change>) -> Value {
        let mut listener = self.state.lock().await;
        let hub = &state.companion;
        let prefs = hub.prefs();
        let mut enabled = prefs.remote_enabled;
        let mut upnp = enabled && prefs.remote_upnp;
        let mut token = prefs.remote_token.filter(|s| !s.is_empty());
        if let Some(change) = change {
            enabled = change.enabled.unwrap_or(enabled);
            listener.error = None;
            if change.rotate_token || (enabled && token.is_none()) {
                let mut bytes = [0; 32];
                match getrandom::fill(&mut bytes) {
                    Ok(()) => token = Some(hex::encode(bytes)),
                    Err(e) => {
                        listener.error = Some(e.to_string());
                        enabled = false;
                    }
                }
            }
            if !enabled {
                listener.stop().await;
            } else if listener.running.is_none() {
                match listen(state.clone(), prefs.remote_port.unwrap_or(7429)).await {
                    Ok(server) => listener.running = Some(server),
                    Err(e) => {
                        listener.error = Some(e.to_string());
                        enabled = false;
                    }
                }
            }
            self.port.store(
                listener.running.as_ref().map_or(0, |r| r.port),
                std::sync::atomic::Ordering::Relaxed,
            );
            hub.team().listening(self.port());
            listener.helper.update(self.port(), "status");
            upnp = enabled && change.upnp.unwrap_or(upnp);
            if upnp {
                if let Some(server) = &listener.running {
                    let port = server.port;
                    listener
                        .mapping
                        .get_or_insert_with(|| super::upnp::Mapping::start(port));
                }
            } else if let Some(mapping) = listener.mapping.take() {
                mapping.stop().await;
            }
            hub.save_remote(enabled, upnp, token.clone());
        }
        let port = listener.running.as_ref().map(|r| r.port);
        let status = listener
            .mapping
            .as_ref()
            .map(|m| m.status.borrow().clone())
            .unwrap_or_default();
        let public_url = status
            .ip
            .zip(status.port)
            .filter(|_| status.active && status.error.is_none())
            .map(|(ip, port)| format!("http://{ip}:{port}"));
        json!({"upnp_enabled":upnp,"upnp_method":status.method,"upnp_active":status.active,"upnp_error":status.error,
            "public_ip":status.ip,"public_url":public_url,"ok":true,"enabled":enabled,"running":port.is_some(),"port":port,"token":token,"error":listener.error})
    }
}

fn phone_address(ip: &std::net::IpAddr) -> bool {
    let ip = ip.to_canonical();
    !ip.is_loopback()
        && !ip.is_unspecified()
        && match ip {
            std::net::IpAddr::V4(v) => !v.is_link_local(),
            std::net::IpAddr::V6(v) => !v.is_unicast_link_local(),
        }
}

#[test]
fn phone_invite_addresses() {
    for ip in [
        "127.0.0.2",
        "0.0.0.0",
        "169.254.1.2",
        "::",
        "::1",
        "fe90::1",
        "::ffff:127.0.0.1",
    ] {
        assert!(!phone_address(&ip.parse().unwrap()));
    }
    assert!(phone_address(&"192.168.1.20".parse().unwrap()));
}

struct Advertisement(mdns_sd::ServiceDaemon, String);

impl Drop for Advertisement {
    fn drop(&mut self) {
        let _ = self.0.unregister(&self.1);
        let _ = self.0.shutdown();
    }
}

fn advertise(
    state: &DashboardState,
    bind: std::net::IpAddr,
    port: u16,
) -> std::io::Result<Advertisement> {
    let id = state.companion.team().phone_id()?;
    let mut info = mdns_sd::ServiceInfo::new(
        "_osminiai._tcp.local.",
        &format!("OSminiAI ({})", &id[..8]),
        &format!("osminiai-{id}.local."),
        if bind.is_unspecified() {
            String::new()
        } else {
            bind.to_string()
        }
        .as_str(),
        port,
        &[("id", id.as_str()), ("v", "osmphone1")][..],
    )
    .map_err(std::io::Error::other)?;
    if bind.is_unspecified() {
        info = info.enable_addr_auto();
    }
    let ad = Advertisement(
        mdns_sd::ServiceDaemon::new().map_err(std::io::Error::other)?,
        info.get_fullname().to_owned(),
    );
    ad.0.register(info).map_err(std::io::Error::other)?;
    Ok(ad)
}

/// Windows lets a second socket bind a specific address on a port a wildcard listener already
/// holds (and lets other processes share ours) unless SO_EXCLUSIVEADDRUSE is set before bind.
#[cfg(windows)]
fn bind_exclusive(ip: std::net::IpAddr, port: u16) -> std::io::Result<TcpListener> {
    use socket2::{Domain, Socket, Type};
    let addr = std::net::SocketAddr::new(ip, port);
    let socket = Socket::new(Domain::for_address(addr), Type::STREAM, None)?;
    socket.set_exclusive_address(true)?;
    socket.set_nonblocking(true)?;
    socket.bind(&addr.into())?;
    socket.listen(1024)?;
    TcpListener::from_std(socket.into())
}

#[cfg(not(windows))]
fn bind_exclusive(ip: std::net::IpAddr, port: u16) -> std::io::Result<TcpListener> {
    let addr = std::net::SocketAddr::new(ip, port);
    let socket = if addr.is_ipv4() {
        tokio::net::TcpSocket::new_v4()?
    } else {
        tokio::net::TcpSocket::new_v6()?
    };
    #[cfg(unix)]
    socket.set_reuseaddr(true)?;
    socket.bind(addr)?;
    socket.listen(1024)
}

async fn listen(state: DashboardState, port: u16) -> std::io::Result<Running> {
    let bind = std::env::var("OSMINIAI_FEED_BIND")
        .unwrap_or_else(|_| "0.0.0.0".into())
        .parse::<std::net::IpAddr>()
        .map_err(std::io::Error::other)?;
    let socket = match bind_exclusive(bind, port) {
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => bind_exclusive(bind, 0)?,
        result => result?,
    };
    let port = socket.local_addr()?.port();
    let (stop, mut rx) = watch::channel(false);
    let advertisement = if bind.is_unspecified() || phone_address(&bind) {
        advertise(&state, bind, port)
            .inspect_err(|e| eprintln!("Phone mDNS unavailable: {e}"))
            .ok()
    } else {
        None
    };
    let app = router(state, rx.clone());
    let task = tokio::spawn(async move {
        let _advertisement = advertisement;
        let _ = axum::serve(
            socket,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .with_graceful_shutdown(async move {
            let _ = rx.changed().await;
        })
        .await;
    });
    Ok(Running { port, stop, task })
}

fn router(state: DashboardState, rx: watch::Receiver<bool>) -> Router {
    let status = dashboard::apply_companion_status;
    Router::new()
        .route(
            "/api/team/inbox/{op}",
            axum::routing::get(super::team::archive::list).post(super::team::archive::action),
        )
        .route("/api/team/heartbeat", post(super::team::heartbeat))
        .route("/api/team/check", post(super::team::check))
        .route(
            "/api/team/context",
            get(super::team::context::bot).head(|| async { StatusCode::NOT_FOUND }),
        )
        .route(
            "/api/team/wake-self",
            post(super::team::wake::register_self),
        )
        // Read-only route list for bots; changing routes stays dashboard-only.
        .route("/api/team/routes", get(super::team::routes))
        // Mini phone app, authorized by the scoped phone token.
        .route("/api/team/chat", get(super::team::chat))
        .route("/api/team/tts", post(super::team::tts))
        .route("/api/team/file/{id}", get(super::team::file))
        // Owner-only paired-phone endpoints. Each handler re-checks the phone token and
        // refuses agents with 403; confirmation is required for every decision.
        .route("/api/phone/approvals", get(super::team::phone::approvals))
        .route("/api/phone/approvals/{id}/decide", post(super::team::phone::decide))
        .route("/api/phone/agents", get(super::team::phone::agents))
        .route("/api/phone/agents/start", post(super::team::phone::start_agent))
        .route("/api/phone/agents/{id}/stop", post(super::team::phone::stop_agent))
        .route("/api/phone/chat/agents", get(super::team::phone_chat::list_agents))
        .route(
            "/api/phone/chat/builtin/{id}/messages",
            get(super::team::phone_chat::builtin_messages),
        )
        .route(
            "/api/phone/chat/builtin/{id}/approve",
            post(super::team::phone_chat::builtin_approve),
        )
        .route(
            "/api/phone/chat/media",
            get(super::team::phone_chat::media_file),
        )
        .route(
            "/api/phone/chat/media/generate",
            post(super::team::phone_chat::media_generate),
        )
        .route("/api/phone/watch", get(super::team::phone_chat::watch))
        .route("/mcp", post(crate::remote_mcp::handle))
        .route("/api/companion/status", post(status).delete(status))
        .route(
            "/api/companion",
            get(dashboard::companion_get).head(|| async { StatusCode::NOT_FOUND }),
        )
        .method_not_allowed_fallback(|| async { StatusCode::NOT_FOUND })
        .layer(DefaultBodyLimit::max(16 * 1024))
        .route(
            "/api/team/message",
            post(super::team::send).layer(DefaultBodyLimit::max(12 * 1024 * 1024)),
        )
        .route(
            "/api/phone/files",
            get(super::team::phone::files)
                .post(super::team::phone::upload)
                .layer(DefaultBodyLimit::max(12 * 1024 * 1024)),
        )
        .route(
            "/api/phone/chat/builtin/{id}/send",
            post(super::team::phone_chat::builtin_send)
                .layer(DefaultBodyLimit::max(12 * 1024 * 1024)),
        )
        .route(
            "/api/team/post",
            post(super::team::post).layer(DefaultBodyLimit::max(12 * 1024 * 1024)),
        )
        .route(
            "/api/team/inbox",
            // Room to acknowledge every message the bounded history can hold.
            axum::routing::get(super::team::archive::active)
                .post(super::team::inbox)
                .layer(DefaultBodyLimit::max(16384)),
        )
        // Server-to-server links use their own link key (checked inside each handler).
        .merge(crate::servers::link_routes_for_feed())
        .layer(middleware::from_fn_with_state(
            (state.companion.clone(), rx),
            authorize,
        ))
        .with_state(state)
}

/// Which credential a remote path accepts. Each token works only on its own
/// paths, so a leaked phone or bot token cannot reach the other surfaces.
#[derive(Debug, PartialEq)]
enum Scope {
    Bot,
    Phone,
    /// Owner-only phone endpoints (/api/phone/): phone token, agents refused with 403.
    Owner,
    Remote,
}
impl Scope {
    fn of(path: &str) -> Self {
        if path.starts_with("/api/team/inbox/")
            || matches!(
                path,
                "/api/team/post"
                    | "/api/team/inbox"
                    | "/api/team/heartbeat"
                    | "/api/team/check"
                    | "/api/team/context"
                    | "/api/team/routes"
                    | "/api/team/wake-self"
            )
        {
            Scope::Bot
        } else if path.starts_with("/api/team/file/")
            || matches!(
                path,
                "/api/team/chat" | "/api/team/message" | "/api/team/tts"
            )
        {
            Scope::Phone
        } else if path.starts_with("/api/phone/") {
            Scope::Owner
        } else {
            Scope::Remote
        }
    }
}

fn needs_phone_control(path: &str) -> bool {
    path == "/api/phone/approvals"
        || path.starts_with("/api/phone/approvals/")
        || path == "/api/phone/agents"
        || path.starts_with("/api/phone/agents/")
}

async fn authorize(
    State((hub, mut stop)): State<(CompanionHub, watch::Receiver<bool>)>,
    request: Request,
    next: Next,
) -> Response {
    // Server link paths check their own link key inside the handler.
    if request.uri().path().starts_with("/api/servers/link/") {
        return next.run(request).await;
    }
    let mut headers = request.headers().get_all(header::AUTHORIZATION).iter();
    let given = headers
        .next()
        .and_then(|s| s.as_bytes().strip_prefix(b"Bearer "));
    let path = request.uri().path();
    let scope = Scope::of(path);
    let token = match scope {
        Scope::Bot => hub.team().token(),
        Scope::Phone | Scope::Owner => hub.team().phone_token(),
        Scope::Remote => hub.prefs().remote_token,
    };
    let owner_only = scope == Scope::Owner;
    // Agents never reach owner endpoints, whatever credential they hold.
    let agent = owner_only
        && (super::team::phone::agent_request(request.headers())
            || std::env::var_os(crate::native::AGENT_MARKER).is_some());
    if !agent
        && headers.next().is_none()
        && given.zip(token).is_some_and(|(given, token)| {
            !token.is_empty() && bool::from(given.ct_eq(token.as_bytes()))
        })
    {
        if owner_only
            && needs_phone_control(path)
            && !crate::host::phone_control_allowed(hub.team().home())
        {
            return (
                StatusCode::FORBIDDEN,
                Json(json!({"ok":false,"error":super::team::phone::PHONE_CONTROL_DISABLED_MSG})),
            )
                .into_response();
        }
        return tokio::select! {
            biased;
            _ = stop.changed() => StatusCode::SERVICE_UNAVAILABLE.into_response(),
            response = next.run(request) => response,
        };
    }
    if owner_only {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({"ok":false,"error":"a paired phone is required"})),
        )
            .into_response();
    }
    (
        StatusCode::UNAUTHORIZED,
        [(header::WWW_AUTHENTICATE, "Bearer")],
        Json(json!({"ok":false,"error":"unauthorized"})),
    )
        .into_response()
}

pub(crate) async fn control(
    State(state): State<DashboardState>,
    headers: HeaderMap,
    method: Method,
    body: axum::body::Bytes,
) -> Response {
    if !dashboard::localhost_request(&headers) {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({"ok":false,"error":"localhost only"})),
        )
            .into_response();
    }
    let change = if method == Method::POST {
        if !headers
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| {
                v.split(';')
                    .next()
                    .unwrap_or_default()
                    .trim()
                    .eq_ignore_ascii_case("application/json")
            })
        {
            return StatusCode::UNSUPPORTED_MEDIA_TYPE.into_response();
        }
        let Ok(change) = serde_json::from_slice(&body) else {
            return StatusCode::BAD_REQUEST.into_response();
        };
        Some(change)
    } else {
        None
    };
    let mut data = state
        .companion
        .remote()
        .configure(state.clone(), change)
        .await;
    let (tailscale, lan) = tokio::task::spawn_blocking(addresses)
        .await
        .unwrap_or_default();
    let url = |ip: Option<Ipv4Addr>| {
        ip.zip(data["port"].as_u64())
            .map(|(ip, port)| format!("http://{ip}:{port}"))
    };
    let urls = json!({"tailscale":url(tailscale),"lan":url(lan)});
    data["urls"] = urls;
    data["tailscale_ip"] = json!(tailscale);
    data["lan_ip"] = json!(lan);
    let port = data["port"].as_u64().unwrap_or_default() as u16;
    data["wifi_firewall_warning"] = json!(crate::wifi_firewall::check(port).await);
    ([(header::CACHE_CONTROL, "no-store")], Json(data)).into_response()
}

pub(super) fn is_tailscale(ip: Ipv4Addr) -> bool {
    matches!(ip.octets(), [100, 64..=127, _, _])
}

fn tailscale() -> Option<Ipv4Addr> {
    let mut cmd = Command::new("tailscale");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    let child = cmd
        .args(["ip", "-4"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn();
    #[cfg(windows)]
    let child = child.or_else(|e| {
        use std::os::windows::process::CommandExt;
        if e.kind() != std::io::ErrorKind::NotFound {
            return Err(e);
        }
        Command::new(r"C:\Program Files\Tailscale\tailscale.exe")
            .creation_flags(0x08000000)
            .args(["ip", "-4"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
    });
    let mut child = child.ok()?;
    let start = Instant::now();
    while child.try_wait().ok()?.is_none() {
        if start.elapsed() >= Duration::from_millis(1500) {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let output = child.wait_with_output().ok()?;
    String::from_utf8_lossy(&output.stdout)
        .split_whitespace()
        .filter_map(|s| s.parse().ok())
        .find(|ip| is_tailscale(*ip))
}

type Addresses = (Option<Ipv4Addr>, Option<Ipv4Addr>);
fn addresses() -> Addresses {
    static CACHE: parking_lot::Mutex<Option<(Instant, Addresses)>> = parking_lot::Mutex::new(None);
    let mut cache = CACHE.lock();
    if let Some((time, ips)) = *cache {
        if time.elapsed() < Duration::from_secs(10) {
            return ips;
        }
    }
    let lan = UdpSocket::bind("0.0.0.0:0")
        .and_then(|socket| {
            socket.connect("1.1.1.1:80")?;
            socket.local_addr()
        })
        .ok()
        .and_then(|addr| match addr.ip() {
            std::net::IpAddr::V4(ip) if !ip.is_loopback() => Some(ip),
            _ => None,
        });
    let ips = (tailscale(), lan);
    *cache = Some((Instant::now(), ips));
    ips
}

#[test]
fn tailscale_range() {
    for (ip, expected) in [
        ("100.63.255.255", false),
        ("100.64.0.0", true),
        ("100.127.255.255", true),
        ("100.128.0.0", false),
    ] {
        assert_eq!(is_tailscale(ip.parse().unwrap()), expected);
    }
}

#[tokio::test]
async fn remote_routes_without_sockets() {
    use axum::body::{to_bytes, Body};
    use tower::ServiceExt;

    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().to_owned();
    let mut config = crate::config::KernelConfig::new(home.clone());
    config.memory_only = true;
    config.workers = 2;
    let kernel = crate::Kernel::boot(config).await.unwrap();
    let local = crate::server::router(kernel.clone());
    let hub = CompanionHub::new(home.clone(), false).0;
    let state = DashboardState {
        kernel,
        companion: hub.clone(),
        updater: crate::updater::UpdateHub::new(home, false),
        signin: crate::signin_stream::SignInManager::new(),
    };
    let (_stop, rx) = watch::channel(false);
    let remote = router(state.clone(), rx);
    let rotate = || {
        hub.remote().configure(
            state.clone(),
            Some(Change {
                enabled: None,
                upnp: None,
                rotate_token: true,
            }),
        )
    };
    let info = rotate().await;
    let token = info["token"].as_str().unwrap();
    let request = |method: Method, path: &str, auth: &str, body: &str| {
        let mut req = Request::builder()
            .method(method)
            .uri(path)
            .header(header::HOST, "100.64.1.2:7429")
            .header(header::CONTENT_TYPE, "application/json");
        if !auth.is_empty() {
            req = req.header(header::AUTHORIZATION, auth);
        }
        req.body(Body::from(body.to_owned())).unwrap()
    };
    let auth = format!("Bearer {token}");
    let Json(team) = super::team::settings(State(state.clone()), Json(json!({"action":"rotate"})))
        .await
        .unwrap();
    let limited = format!("Bearer {}", team["token"].as_str().unwrap());
    for path in ["/ui/mini-chat", "/api/team/mini", "/api/team/chat"] {
        for (credential, expected) in [("", 200), (&limited[..], 403)] {
            let mut req = request(Method::GET, path, credential, "");
            req.headers_mut()
                .insert(header::HOST, "localhost".parse().unwrap());
            let res = local.clone().oneshot(req).await.unwrap();
            assert_eq!(res.status(), expected);
            if expected == 200 {
                let bytes = to_bytes(res.into_body(), 65536).await.unwrap();
                let body = std::str::from_utf8(&bytes).unwrap();
                assert!(!body.contains("token"));
                if path == "/ui/mini-chat" {
                    assert!(body.contains("Open full card") && body.contains("ArrowDown"));
                }
            }
        }
    }
    for path in [
        "/api/team/mini",
        "/api/team/invite",
        "/api/team/message",
        "/api/team/route",
        "/api/team/wake",
        "/api/team",
        "/api/team/open",
        "/api/companion/status",
        "/mcp",
    ] {
        let req = request(Method::POST, path, &limited, "{}");
        assert_eq!(
            remote.clone().oneshot(req).await.unwrap().status(),
            401,
            "{path}"
        );
        if path.starts_with("/api/team") {
            // The phone token alone opens /api/team/message remotely.
            let expected = if path == "/api/team/message" {
                401
            } else {
                404
            };
            let req = request(Method::POST, path, &auth, "{}");
            assert_eq!(
                remote.clone().oneshot(req).await.unwrap().status(),
                expected
            );
            for credential in [&limited, &auth] {
                let mut req = request(Method::POST, path, credential, "{}");
                req.headers_mut()
                    .insert(header::HOST, "localhost".parse().unwrap());
                assert_eq!(local.clone().oneshot(req).await.unwrap().status(), 403);
            }
        }
    }
    for path in ["/api/team/inbox", "/api/team/post", "/api/team/check", "/api/team/heartbeat"] {
        for (credential, expected) in [(&auth, 401), (&limited, 200)] {
            let body = json!({"bot":uuid::Uuid::new_v4().to_string(),"doing":"hello"}).to_string();
            let req = request(Method::POST, path, credential, &body);
            assert_eq!(
                remote.clone().oneshot(req).await.unwrap().status(),
                expected
            );
        }
    }
    // Bots can list every route state with their own token, read-only.
    let _ = super::team::route(
        State(state.clone()),
        Json(json!({"bot":"Routed","on":true})),
    )
    .await
    .unwrap();
    for (credential, expected) in [(&auth, 401), (&limited, 200)] {
        let req = request(Method::GET, "/api/team/routes", credential, "");
        let res = remote.clone().oneshot(req).await.unwrap();
        assert_eq!(res.status(), expected);
        if expected == 200 {
            let v: Value =
                serde_json::from_slice(&to_bytes(res.into_body(), 65536).await.unwrap()).unwrap();
            assert_eq!(v["ok"], true);
            assert_eq!(v["route_all"], false);
            let bots = v["bots"].as_array().unwrap();
            assert!(bots.contains(&json!({"bot":"Routed","route_outputs":true})));
            assert!(bots.iter().all(|b| b["route_outputs"].is_boolean()));
        }
    }
    // Needs-you posts through the bot token.
    let ask = json!({"bot":"Routed","doing":"Pick","needs_you":true,"question":"Pick",
        "options":["A","B"],"links":["https://example.org/"]});
    let req = request(Method::POST, "/api/team/post", &limited, &ask.to_string());
    assert_eq!(remote.clone().oneshot(req).await.unwrap().status(), 200);
    let bad = json!({"bot":"Routed","doing":"Pick","needs_you_kind":"vote"});
    let req = request(Method::POST, "/api/team/post", &limited, &bad.to_string());
    assert_eq!(remote.clone().oneshot(req).await.unwrap().status(), 400);
    let Json(view) = super::team::view(State(state.clone())).await.unwrap();
    let persisted: Value = serde_json::from_slice(
        &std::fs::read(dir.path().join("team/history.json")).unwrap(),
    ).unwrap();
    assert!(persisted["last_seen"]["Routed"].is_string());
    assert_eq!(view["bot_health"]["Routed"]["state"], "online");
    let post = view["posts"].as_array().unwrap().last().unwrap().clone();
    assert_eq!(post["needs_you_kind"], "question");
    assert_eq!(post["options"], json!(["A", "B"]));
    let req = request(Method::POST, "/api/team/routes", &limited, "{}");
    assert_ne!(remote.clone().oneshot(req).await.unwrap().status(), 200);
    for (op, body, expected) in [
        ("clear", json!({"all":true}), 200),
        ("purge", json!({"all":true}), 400),
        ("restore", json!({"all":true}), 200),
    ] {
        for (credential, status) in [(&auth, 401), (&limited, expected)] {
            let req = request(
                Method::POST,
                &format!("/api/team/inbox/{op}"),
                credential,
                &body.to_string(),
            );
            assert_eq!(remote.clone().oneshot(req).await.unwrap().status(), status);
        }
    }
    // Remote /api/team/wake-self requires the Team bot token; dashboard-only /api/team/wake refuses it.
    let wake_body = json!({"bot":"Routed","op":"status"}).to_string();
    assert_eq!(
        remote
            .clone()
            .oneshot(request(Method::POST, "/api/team/wake-self", "", &wake_body))
            .await
            .unwrap()
            .status(),
        401
    );
    assert_eq!(
        remote
            .clone()
            .oneshot(request(
                Method::POST,
                "/api/team/wake-self",
                "Bearer wrong",
                &wake_body
            ))
            .await
            .unwrap()
            .status(),
        401
    );
    assert_eq!(
        remote
            .clone()
            .oneshot(request(
                Method::POST,
                "/api/team/wake-self",
                &auth,
                &wake_body
            ))
            .await
            .unwrap()
            .status(),
        401
    );
    assert_eq!(
        remote
            .clone()
            .oneshot(request(
                Method::POST,
                "/api/team/wake-self",
                &limited,
                &wake_body
            ))
            .await
            .unwrap()
            .status(),
        200
    );
    for op in ["approve", "reject"] {
        let approve_body = json!({"op":op,"bot":"Routed"}).to_string();
        assert_eq!(
            remote
                .clone()
                .oneshot(request(
                    Method::POST,
                    "/api/team/wake",
                    &limited,
                    &approve_body
                ))
                .await
                .unwrap()
                .status(),
            401
        );
        let mut req = request(Method::POST, "/api/team/wake", &limited, &approve_body);
        req.headers_mut()
            .insert(header::HOST, "localhost".parse().unwrap());
        assert_eq!(local.clone().oneshot(req).await.unwrap().status(), 403);
    }
    let _ = super::team::settings(State(state.clone()), Json(json!({"action":"revoke"})))
        .await
        .unwrap();
    let req = request(Method::POST, "/api/team/inbox", &limited, "{}");
    assert_eq!(remote.clone().oneshot(req).await.unwrap().status(), 401);
    let get = "/api/companion";
    let post = "/api/companion/status";
    for method in [Method::GET, Method::POST] {
        for path in [
            "/api/companion/auth",
            "/api/companion/auth/status",
            "/api/companion/install",
            "/api/companion/install/status",
            "/api/companion/custom",
            "/api/companion/runs",
            "/api/companion/runs/test/log",
            "/api/companion/runs/test/stop",
            "/api/companion/launch",
            "/api/companion/agents",
        ] {
            let req = request(method.clone(), path, "", "{}");
            assert_eq!(local.clone().oneshot(req).await.unwrap().status(), 403);
            for (name, value) in [
                ("x-osminiai-agent", "1"),
                ("user-agent", "Mozilla/5.0 OSminiAI-Agent"),
            ] {
                let mut req = request(method.clone(), path, "", "{}");
                req.headers_mut()
                    .insert(header::HOST, "localhost".parse().unwrap());
                req.headers_mut().insert(name, value.parse().unwrap());
                assert_eq!(
                    local.clone().oneshot(req).await.unwrap().status(),
                    403,
                    "{method} {path} {name}"
                );
            }
            let req = request(method.clone(), path, &auth, "{}");
            assert_eq!(remote.clone().oneshot(req).await.unwrap().status(), 404);
        }
        let req = request(method, "/api/companion/remote", "", "{}");
        assert_eq!(local.clone().oneshot(req).await.unwrap().status(), 403);
    }
    for path in ["/api/companion/launch", "/api/companion/agents"] {
        let mut req = request(Method::GET, path, "", "");
        req.headers_mut()
            .insert(header::HOST, "localhost".parse().unwrap());
        assert_eq!(local.clone().oneshot(req).await.unwrap().status(), 200);
        let mut req = request(Method::POST, path, "", "{}");
        req.headers_mut()
            .insert(header::HOST, "localhost".parse().unwrap());
        req.extensions_mut().insert(axum::extract::ConnectInfo(
            "10.0.0.1:4312".parse::<std::net::SocketAddr>().unwrap(),
        ));
        assert_eq!(local.clone().oneshot(req).await.unwrap().status(), 403);
    }
    for upnp in [true, false] {
        let mut req = request(
            Method::POST,
            "/api/companion/remote",
            "",
            &json!({"enabled":false,"upnp":upnp}).to_string(),
        );
        req.headers_mut()
            .insert(header::HOST, "localhost".parse().unwrap());
        let response = local.clone().oneshot(req).await.unwrap();
        assert_eq!(response.status(), 200);
        let data: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), 8192).await.unwrap()).unwrap();
        assert_eq!(data["upnp_enabled"], false);
        assert_eq!(data["upnp_active"], false);
        for field in ["public_url", "public_ip", "upnp_error", "upnp_method"] {
            assert_eq!(data.get(field), Some(&Value::Null));
        }
    }
    let oversized = "x".repeat(16385);
    for (method, path, credentials, body, expected) in [
        (Method::GET, "/unknown", "", "", 401),
        (Method::POST, post, "Bearer wrong", &oversized, 401),
        (Method::GET, get, "Basic invalid", "", 401),
        (Method::POST, post, &auth, &oversized, 413),
        (Method::POST, get, &auth, "", 404),
        (Method::GET, "/api/files", &auth, "", 404),
        (Method::GET, "/api/companion/remote", &auth, "", 404),
        (Method::POST, "/api/shutdown", &auth, "", 404),
        (Method::GET, "/v1/status", &auth, "", 404),
        (Method::POST, "/mcp", "", "", 401),
        (Method::POST, "/mcp", "Bearer bad", "", 401),
        (Method::POST, "/mcp", &auth, "", 404),
        (Method::POST, post, &auth, r#"{"message":"Testing"}"#, 200),
        (Method::GET, get, &auth, "", 200),
        (Method::DELETE, post, &auth, "", 200),
    ] {
        let req = request(method, path, credentials, body);
        let res = remote.clone().oneshot(req).await.unwrap();
        assert_eq!(res.status(), expected, "{path}");
        let bytes = to_bytes(res.into_body(), 65536).await.unwrap();
        assert!(!String::from_utf8_lossy(&bytes).contains(token));
    }
    let mut req = request(
        Method::POST,
        post,
        &auth,
        r#"{"agent":"Remote","message":"Testing"}"#,
    );
    req.extensions_mut().insert(axum::extract::ConnectInfo(
        "100.64.1.2:4312".parse::<std::net::SocketAddr>().unwrap(),
    ));
    assert_eq!(remote.clone().oneshot(req).await.unwrap().status(), 200);
    assert_eq!(hub.history()[0]["source"], "remote 100.64.1.2");
    crate::remote_mcp::check_routes(&state, &remote, &auth).await;
    rotate().await;
    let req = request(Method::GET, get, &auth, "");
    assert_eq!(remote.oneshot(req).await.unwrap().status(), 401);
}

#[test]
fn token_scopes() {
    for path in [
        "/api/team/post",
        "/api/team/inbox",
        "/api/team/inbox/clear",
        "/api/team/check",
        "/api/team/heartbeat",
        "/api/team/routes",
        "/api/team/wake-self",
    ] {
        assert_eq!(Scope::of(path), Scope::Bot, "{path}");
    }
    for path in [
        "/api/team/chat",
        "/api/team/message",
        "/api/team/tts",
        "/api/team/file/x",
    ] {
        assert_eq!(Scope::of(path), Scope::Phone, "{path}");
    }
    for path in [
        "/mcp",
        "/api/companion",
        "/api/companion/status",
        "/api/team/chatx",
        "/api/team/file",
        "/api/team/phone-invite",
        "/api/team",
    ] {
        assert_eq!(Scope::of(path), Scope::Remote, "{path}");
    }
}

#[tokio::test]
async fn context_is_read_only_and_bot_scoped() {
    use super::team::{context, settings};
    use axum::body::{to_bytes, Body};
    use tower::ServiceExt;

    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let state = super::team::tests::state(home).await;
    let (_stop, rx) = watch::channel(false);
    let remote = router(state.clone(), rx);
    for action in ["rotate", "rotate_phone"] {
        let _ = settings(State(state.clone()), Json(json!({"action":action})))
            .await
            .unwrap();
    }
    let bot = state.companion.team().token().unwrap();
    let phone = state.companion.team().phone_token().unwrap();
    let call = |method: Method, path: &str, token: &str| {
        let mut req = Request::builder()
            .method(method)
            .uri(path)
            .header(header::HOST, "100.64.1.2:7429")
            .header(header::CONTENT_TYPE, "application/json");
        if !token.is_empty() {
            req = req.header(header::AUTHORIZATION, format!("Bearer {token}"));
        }
        let req = req.body(Body::from(r#"{"share":true}"#)).unwrap();
        let remote = remote.clone();
        async move {
            let res = remote.oneshot(req).await.unwrap();
            let status = res.status().as_u16();
            let body = to_bytes(res.into_body(), 1 << 20).await.unwrap();
            (
                status,
                serde_json::from_slice::<Value>(&body).unwrap_or_default(),
            )
        }
    };
    let path = "/api/team/context";
    for token in ["", "wrong", &phone] {
        assert_eq!(call(Method::GET, path, token).await.0, 401);
    }
    let folder = tempfile::tempdir().unwrap();
    std::fs::write(folder.path().join("plan.txt"), "sunrise").unwrap();
    for input in [
        json!({"add_folder":folder.path()}),
        json!({"note":"private plan"}),
    ] {
        let _ = context::configure(
            State(state.clone()),
            Json(serde_json::from_value(input).unwrap()),
        )
        .await
        .unwrap();
    }
    let Json(preview) = context::owner(State(state.clone())).await.unwrap();
    assert_eq!(preview["preview"], true);
    assert_eq!(preview["settings"]["share"], false);
    assert!(preview["text"].as_str().unwrap().contains("private plan"));
    let file = home.join("team/context.json");
    let original = std::fs::read(&file).unwrap();
    for method in [Method::POST, Method::PUT, Method::HEAD] {
        assert_eq!(call(method, path, &bot).await.0, 404);
    }
    assert!(
        call(Method::POST, "/api/team/context-settings", &bot)
            .await
            .0
            >= 400
    );
    for query in ["?share=true&note=x&add_folder=x", "?q=sunrise"] {
        assert_eq!(
            call(Method::GET, &format!("{path}{query}"), &bot).await,
            (
                200,
                json!({"shared":false,"text":"Context sharing is off."})
            )
        );
    }
    assert_eq!(std::fs::read(file).unwrap(), original);
    let _ = context::configure(State(state), Json(context::Change::Share(true)))
        .await
        .unwrap();
    let (status, v) = call(Method::GET, path, &bot).await;
    assert_eq!(status, 200);
    assert_eq!(v["text"], preview["text"]);
    assert!(v.get("settings").is_none());
    let hash = v["hash"].as_str().unwrap();
    let url = format!("{path}?since={hash}&q=");
    assert_eq!(
        call(Method::GET, &url, &bot).await.1,
        json!({"hash":hash,"unchanged":true})
    );
    assert_eq!(
        call(Method::GET, &format!("{url}sunrise"), &bot).await.1["results"][0]["snippet"],
        "[sunrise]"
    );
}

#[tokio::test]
async fn phone_token_is_scoped() {
    use axum::body::{to_bytes, Body};
    use tower::ServiceExt;

    let dir = tempfile::tempdir().unwrap();
    let state = super::team::tests::state(dir.path()).await;
    let hub = state.companion.clone();
    let (_stop, rx) = watch::channel(false);
    let remote = router(state.clone(), rx);
    let feed = hub
        .remote()
        .configure(
            state.clone(),
            Some(Change {
                enabled: None,
                upnp: None,
                rotate_token: true,
            }),
        )
        .await;
    let feed = format!("Bearer {}", feed["token"].as_str().unwrap());
    let settings = |action: &str| {
        super::team::settings(State(state.clone()), Json(json!({ "action": action })))
    };
    let Json(team) = settings("rotate").await.unwrap();
    let bot = format!("Bearer {}", team["token"].as_str().unwrap());
    let _ = settings("rotate_phone").await.unwrap();
    let phone_token = hub.team().phone_token().unwrap();
    assert_ne!(Some(&phone_token), hub.team().token().as_ref());
    let phone = format!("Bearer {phone_token}");
    let call = |method: Method, path: &str, auth: &str, body: Value| {
        let mut req = Request::builder()
            .method(method)
            .uri(path)
            .header(header::HOST, "100.64.1.2:7429")
            .header(header::CONTENT_TYPE, "application/json");
        if !auth.is_empty() {
            req = req.header(header::AUTHORIZATION, auth);
        }
        let req = req.body(Body::from(body.to_string())).unwrap();
        let remote = remote.clone();
        async move {
            let res = remote.oneshot(req).await.unwrap();
            let status = res.status().as_u16();
            let headers = res.headers().clone();
            let body = to_bytes(res.into_body(), 1 << 20).await.unwrap();
            (status, headers, body)
        }
    };
    // Share routes are dashboard-only: remote feed token gets 404; scoped phone/bot tokens get 401.
    for (method, route) in [
        (Method::GET, "/api/share/preview"),
        (Method::GET, "/api/share/download"),
        (Method::POST, "/api/share/save"),
        (Method::GET, "/api/share/targets"),
        (Method::POST, "/api/share/send/preview"),
        (Method::POST, "/api/share/send"),
        (Method::GET, "/api/share/offers"),
        (Method::POST, "/api/share/offers/x/dismiss"),
    ] {
        assert_eq!(call(method.clone(), route, &feed, json!({})).await.0, 404);
        assert_eq!(call(method.clone(), route, &phone, json!({})).await.0, 401);
        assert_eq!(call(method, route, &bot, json!({})).await.0, 401);
    }
    // A bot posts a file the phone can then download.
    let (status, _, body) = call(
        Method::POST,
        "/api/team/post",
        &bot,
        json!({"bot":"bot","doing":"picture","files":[{"name":"a.gif","data":"R0lGODlhcGljdHVyZQ=="}]}),
    )
    .await;
    assert_eq!(status, 200);
    let post_id = serde_json::from_slice::<Value>(&body).unwrap()["message_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let (status, _, body) = call(Method::GET, "/api/team/chat", &phone, Value::Null).await;
    assert_eq!(status, 200);
    let text = String::from_utf8_lossy(&body);
    assert!(!text.contains(&phone_token) && !text.contains(&bot[7..]));
    let chat: Value = serde_json::from_slice(&body).unwrap();
    let file_id = chat["posts"][0]["files"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let file = format!("/api/team/file/{file_id}");
    let (status, _, body) = call(Method::GET, &file, &phone, Value::Null).await;
    assert_eq!((status, &body[..]), (200, &b"GIF89apicture"[..]));
    let (status, _, _) = call(Method::GET, "/api/team/file/missing", &phone, Value::Null).await;
    assert_eq!(status, 404);
    let message = json!({"bot":"bot","text":format!("hi {phone_token}"),"reply_to":post_id,"files":[{"name":"reply.gif","data":"R0lGODlhcGljdHVyZQ=="}]});
    let (status, _, body) = call(Method::POST, "/api/team/message", &phone, message.clone()).await;
    assert_eq!(status, 200);
    let mid = serde_json::from_slice::<Value>(&body).unwrap()["id"].clone();
    let (_, _, body) = call(Method::GET, "/api/team/chat", &phone, Value::Null).await;
    let chat: Value = serde_json::from_slice(&body).unwrap();
    let sent = chat["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["id"] == mid)
        .unwrap();
    assert_eq!(sent["reply_to"], post_id.as_str());
    assert_eq!(sent["text"], "hi [REDACTED]");
    let reply_file = format!(
        "/api/team/file/{}",
        sent["files"][0]["id"].as_str().unwrap()
    );
    let (status, _, body) = call(Method::GET, &reply_file, &phone, Value::Null).await;
    assert_eq!((status, &body[..]), (200, &b"GIF89apicture"[..]));
    let (status, _, body) = call(Method::POST, "/api/team/tts", &phone, json!({"text":"  "})).await;
    assert_eq!(status, 400);
    assert_eq!(
        serde_json::from_slice::<Value>(&body).unwrap()["error"],
        "invalid text"
    );
    let (status, _, body) = call(
        Method::POST,
        "/api/team/tts",
        &phone,
        json!({"text":"Hello"}),
    )
    .await;
    assert_eq!(status, 503);
    let error: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        error,
        json!({"ok":false,"error":"Mini voice model not available on PC"})
    );
    // The phone token opens nothing else.
    for (method, path) in [
        (Method::POST, "/mcp"),
        (Method::POST, "/api/team/post"),
        (Method::POST, "/api/team/inbox"),
        (Method::GET, "/api/team/inbox"),
        (Method::POST, "/api/team/inbox/clear"),
        (Method::POST, "/api/team/check"),
        (Method::POST, "/api/team/heartbeat"),
        (Method::GET, "/api/companion"),
        (Method::POST, "/api/companion/status"),
        (Method::POST, "/api/team/phone-invite"),
        (Method::POST, "/api/team"),
    ] {
        let (status, _, _) = call(method, path, &phone, json!({"bot":"bot","doing":"x"})).await;
        assert_eq!(status, 401, "{path}");
    }
    // Bot and feed tokens cannot use the phone endpoints.
    for credential in [&bot, &feed, "", "Bearer "] {
        for (method, path) in [
            (Method::GET, "/api/team/chat"),
            (Method::POST, "/api/team/message"),
            (Method::POST, "/api/team/tts"),
            (Method::GET, &file[..]),
        ] {
            let (status, _, _) = call(method, path, credential, message.clone()).await;
            assert_eq!(status, 401, "{path} {credential}");
        }
    }
    // Rotating the phone token leaves the bot token alone and locks out the old one.
    let _ = settings("rotate_phone").await.unwrap();
    assert_ne!(hub.team().phone_token().unwrap(), phone_token);
    let (status, _, _) = call(Method::GET, "/api/team/chat", &phone, Value::Null).await;
    assert_eq!(status, 401);
    let (status, _, _) = call(Method::POST, "/api/team/check", &bot, json!({})).await;
    assert_eq!(status, 200);
}

#[tokio::test]
async fn muted_reports_only_update_history() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().to_owned();
    let mut config = crate::config::KernelConfig::new(home.clone());
    config.memory_only = true;
    let kernel = crate::Kernel::boot(config).await.unwrap();
    let hub = CompanionHub::new(home.clone(), false).0;
    let post = json!({"agent":"Codex","message":"Working"});
    hub.report(&kernel, post.clone()).unwrap();
    hub.mute("Codex".into(), true);
    assert!(hub.api_value()["external_active"].is_null());
    let hub = CompanionHub::new(home, false).0;
    let result = hub.report(&kernel, post.clone()).unwrap();
    assert!(result["entry"].is_null());
    assert!(result["external_active"].is_null());
    assert_eq!(hub.history()[0]["muted"], true);
    assert_eq!(hub.history()[0]["message"], "Working");
    hub.mute("Codex".into(), false);
    assert_eq!(
        hub.report(&kernel, post).unwrap()["entry"]["agent"],
        "Codex"
    );
    hub.report(&kernel, json!({"agent":"Codex","clear":true}))
        .unwrap();
    assert_eq!(hub.history(), json!([]));
}

#[test]
fn owner_paths_have_their_own_scope() {
    for path in [
        "/api/phone/files",
        "/api/phone/approvals",
        "/api/phone/approvals/x/decide",
        "/api/phone/agents",
        "/api/phone/agents/start",
        "/api/phone/agents/x/stop",
    ] {
        assert_eq!(Scope::of(path), Scope::Owner, "{path}");
    }
    assert_eq!(Scope::of("/api/phoneish"), Scope::Remote);
}

#[tokio::test]
async fn owner_endpoints_serve_only_the_paired_phone() {
    use axum::body::{to_bytes, Body};
    use tower::ServiceExt;

    let dir = tempfile::tempdir().unwrap();
    let state = super::team::tests::state(dir.path()).await;
    let hub = state.companion.clone();
    let (_stop, rx) = watch::channel(false);
    let remote = router(state.clone(), rx);
    for action in ["rotate", "rotate_phone"] {
        let _ = super::team::settings(State(state.clone()), Json(json!({ "action": action })))
            .await
            .unwrap();
    }
    let feed = hub
        .remote()
        .configure(
            state.clone(),
            Some(Change {
                enabled: None,
                upnp: None,
                rotate_token: true,
            }),
        )
        .await;
    let feed = format!("Bearer {}", feed["token"].as_str().unwrap());
    let bot = format!("Bearer {}", hub.team().token().unwrap());
    let phone = format!("Bearer {}", hub.team().phone_token().unwrap());
    let call = |method: Method, path: &str, auth: &str, agent: Option<&str>, body: Value| {
        let mut req = Request::builder()
            .method(method)
            .uri(path)
            .header(header::HOST, "100.64.1.2:7429")
            .header(header::CONTENT_TYPE, "application/json");
        if !auth.is_empty() {
            req = req.header(header::AUTHORIZATION, auth);
        }
        match agent {
            Some("header") => req = req.header("x-osminiai-agent", "1"),
            Some("ua") => req = req.header(header::USER_AGENT, "OSminiAI-Agent/2.0"),
            _ => {}
        }
        let req = req.body(Body::from(body.to_string())).unwrap();
        let remote = remote.clone();
        async move {
            let res = remote.oneshot(req).await.unwrap();
            let status = res.status().as_u16();
            let body = to_bytes(res.into_body(), 1 << 20).await.unwrap();
            (status, body)
        }
    };
    let routes = [
        (Method::GET, "/api/phone/files"),
        (Method::POST, "/api/phone/files"),
        (Method::GET, "/api/phone/approvals"),
        (Method::POST, "/api/phone/approvals/x/decide"),
        (Method::GET, "/api/phone/agents"),
        (Method::POST, "/api/phone/agents/start"),
        (Method::POST, "/api/phone/agents/x/stop"),
    ];
    // Existing/newly paired phone WITHOUT explicit host phone_control grant gets 403 on
    // approvals and agents (never silently granted on upgrade), while files still work.
    let (status, _) = call(Method::GET, "/api/phone/files", &phone, None, Value::Null).await;
    assert_eq!(status, 200);
    for (method, path) in [
        (Method::GET, "/api/phone/approvals"),
        (Method::POST, "/api/phone/approvals/x/decide"),
        (Method::GET, "/api/phone/agents"),
        (Method::POST, "/api/phone/agents/start"),
        (Method::POST, "/api/phone/agents/x/stop"),
    ] {
        let (status, body) = call(method, path, &phone, None, json!({})).await;
        assert_eq!(status, 403, "ungranted {path}");
        let v: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["error"], super::team::phone::PHONE_CONTROL_DISABLED_MSG);
    }
    // The phone or remote callers can NEVER reach /api/host to self-grant phone_control.
    assert_eq!(
        call(
            Method::POST,
            "/api/host",
            &phone,
            None,
            json!({"action": "phone_control", "state": "allow"})
        )
        .await
        .0,
        401
    );
    assert_eq!(
        call(
            Method::POST,
            "/api/host",
            &feed,
            None,
            json!({"action": "phone_control", "state": "allow"})
        )
        .await
        .0,
        404
    );
    // Owner explicitly grants phone-control on the computer.
    crate::host::admin(
        dir.path(),
        crate::host::Action::PhoneControl {
            state: crate::host::PhoneControl::Allow,
        },
    )
    .unwrap();
    // Unpaired devices, the bot (agent) token, the feed token and agent-marked callers: 403.
    let refused = [
        ("", None),
        ("Bearer nope", None),
        (bot.as_str(), None),
        (feed.as_str(), None),
        (phone.as_str(), Some("header")),
        (phone.as_str(), Some("ua")),
    ];
    for (credential, agent) in refused {
        for (method, path) in routes.clone() {
            let (status, _) = call(method, path, credential, agent, json!({})).await;
            assert_eq!(status, 403, "{path} {credential} agent={agent:?}");
        }
    }
    // The paired phone with the host grant reads approvals, agents and files.
    for path in ["/api/phone/approvals", "/api/phone/agents", "/api/phone/files"] {
        let (status, body) = call(Method::GET, path, &phone, None, Value::Null).await;
        assert_eq!(status, 200, "{path}");
        assert_eq!(serde_json::from_slice::<Value>(&body).unwrap()["ok"], true);
    }
    // Deciding or stopping without the explicit confirmation field does nothing (428).
    let (status, _) = call(
        Method::POST,
        "/api/phone/approvals/x/decide",
        &phone,
        None,
        json!({"decision": "approve"}),
    )
    .await;
    assert_eq!(status, 428);
    let (status, _) = call(Method::POST, "/api/phone/agents/x/stop", &phone, None, json!({})).await;
    assert_eq!(status, 428);
    // A general file goes through the phone upload route and comes back by download.
    let upload = json!({"bot": "docbot", "text": "", "files": [{"name": "plan.pdf", "data": "JVBERi0xLjQK"}]});
    let (status, _) = call(Method::POST, "/api/phone/files", &phone, None, upload).await;
    assert_eq!(status, 200);
    let traversal = json!({"bot": "docbot", "text": "", "files": [{"name": "../escape.pdf", "data": "JVBERi0xLjQK"}]});
    let (status, _) = call(Method::POST, "/api/phone/files", &phone, None, traversal).await;
    assert_eq!(status, 400);
    let bad = json!({"bot": "docbot", "text": "", "files": [{"name": "plan.exe", "data": "TVo="}]});
    let (status, _) = call(Method::POST, "/api/phone/files", &phone, None, bad).await;
    assert_eq!(status, 415);
    let (_, body) = call(Method::GET, "/api/phone/files", &phone, None, Value::Null).await;
    let listed: Value = serde_json::from_slice(&body).unwrap();
    let id = listed["files"][0]["id"].as_str().unwrap().to_owned();
    let (status, body) = call(Method::GET, &format!("/api/team/file/{id}"), &phone, None, Value::Null).await;
    assert_eq!((status, &body[..]), (200, &b"%PDF-1.4\n"[..]));
    // Old phone tokens stop working after rotation, and rotation revokes phone_control until re-granted.
    let _ = super::team::settings(State(state.clone()), Json(json!({ "action": "rotate_phone" })))
        .await
        .unwrap();
    let (status, _) = call(Method::GET, "/api/phone/approvals", &phone, None, Value::Null).await;
    assert_eq!(status, 403);
    let new_phone = format!("Bearer {}", hub.team().phone_token().unwrap());
    assert_eq!(call(Method::GET, "/api/phone/files", &new_phone, None, Value::Null).await.0, 200);
    assert_eq!(call(Method::GET, "/api/phone/approvals", &new_phone, None, Value::Null).await.0, 403);
    assert_eq!(call(Method::GET, "/api/phone/agents", &new_phone, None, Value::Null).await.0, 403);
}

// A single runtime worker makes an accidental blocking approval wait deterministic:
// listing/deciding must finish while the VFS request is still pending.
#[tokio::test(flavor = "current_thread")]
async fn approvals_do_not_block_vfs_http_runtime() {
    use axum::body::{to_bytes, Body};
    use tower::ServiceExt;

    let dir = tempfile::tempdir().unwrap();
    let state = super::team::tests::state(dir.path()).await;
    let _ = super::team::settings(State(state.clone()), Json(json!({"action": "rotate_phone"})))
        .await.unwrap();
    crate::host::admin(dir.path(), crate::host::Action::PhoneControl {
        state: crate::host::PhoneControl::Allow,
    }).unwrap();
    let phone = format!("Bearer {}", state.companion.team().phone_token().unwrap());
    let gate = state.kernel.approvals();
    gate.set_enabled(true).unwrap();
    gate.set_timeout_ms(5_000).unwrap();
    let (_stop, rx) = watch::channel(false);
    let remote = router(state.clone(), rx);
    let local = axum::Router::new()
        .route("/v1/vfs/file", axum::routing::post(crate::dashboard::vfs_write)
            .delete(crate::dashboard::vfs_delete))
        .with_state(state);

    for method in [Method::POST, Method::DELETE] {
        for approve in [false, true] {
            let request = Request::builder().method(method.clone())
                .uri("/v1/vfs/file?path=../approval-regression.txt")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"path":"../approval-regression.txt","content":"x"}"#)).unwrap();
            let writer = tokio::spawn(local.clone().oneshot(request));
            let started = std::time::Instant::now();
            let item = loop {
                let response = remote.clone().oneshot(Request::builder()
                    .uri("/api/phone/approvals")
                    .header(header::AUTHORIZATION, &phone)
                    .body(Body::empty()).unwrap()).await.unwrap();
                assert_eq!(response.status(), StatusCode::OK);
                let bytes = to_bytes(response.into_body(), 1 << 20).await.unwrap();
                let data: Value = serde_json::from_slice(&bytes).unwrap();
                if let Some(item) = data["approvals"].as_array().unwrap().first() {
                    break item.clone();
                }
                assert!(started.elapsed() < std::time::Duration::from_secs(2), "runtime blocked waiting for approval");
                assert!(!writer.is_finished(), "VFS request finished before owner decision");
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            };
            assert!(started.elapsed() < std::time::Duration::from_secs(2));
            assert!(!writer.is_finished());
            let id = item["id"].as_str().unwrap();
            let decision = if approve { "approve" } else { "deny" };
            let response = remote.clone().oneshot(Request::builder()
                .method(Method::POST).uri(format!("/api/phone/approvals/{id}/decide"))
                .header(header::AUTHORIZATION, &phone)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({"decision": decision, "confirm": format!("{decision}:{id}")}).to_string())).unwrap())
                .await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            let response = tokio::time::timeout(std::time::Duration::from_secs(2), writer)
                .await.unwrap().unwrap().unwrap();
            // Approval does not override traversal validation.
            assert!(response.status().is_client_error());
            assert!(gate.pending().is_empty());
            let decided = gate.list().into_iter().find(|a| a.id == id).unwrap();
            assert_eq!(decided.state, if approve {
                crate::approvals::ApprovalState::Allowed
            } else {
                crate::approvals::ApprovalState::Denied
            });
        }
    }
}
