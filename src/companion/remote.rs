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
        if let Some(mapping) = self.mapping.take() {
            mapping.stop().await;
        }
        if let Some(server) = self.running.take() {
            let _ = server.stop.send(true);
            let _ = server.task.await;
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

    pub(super) fn port(&self) -> u16 {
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
        let ips = match std::env::var("OSMINIAI_FEED_BIND")
            .ok()
            .and_then(|v| v.parse::<std::net::IpAddr>().ok())
            .filter(|ip| !ip.is_unspecified())
        {
            Some(ip) => vec![ip],
            None => [ts, lan, Some(Ipv4Addr::LOCALHOST)]
                .into_iter()
                .flatten()
                .map(Into::into)
                .collect(),
        };
        Some(
            ips.into_iter()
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

async fn listen(state: DashboardState, port: u16) -> std::io::Result<Running> {
    let bind = std::env::var("OSMINIAI_FEED_BIND")
        .unwrap_or_else(|_| "0.0.0.0".into())
        .parse::<std::net::IpAddr>()
        .map_err(std::io::Error::other)?;
    let socket = match TcpListener::bind((bind, port)).await {
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => TcpListener::bind((bind, 0)).await?,
        result => result?,
    };
    let port = socket.local_addr()?.port();
    let (stop, mut rx) = watch::channel(false);
    let app = router(state, rx.clone());
    let task = tokio::spawn(async move {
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
        .route("/api/team/check", post(super::team::check))
        .route("/mcp", post(crate::remote_mcp::handle))
        .route("/api/companion/status", post(status).delete(status))
        .route(
            "/api/companion",
            get(dashboard::companion_get).head(|| async { StatusCode::NOT_FOUND }),
        )
        .method_not_allowed_fallback(|| async { StatusCode::NOT_FOUND })
        .layer(DefaultBodyLimit::max(16 * 1024))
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
        .layer(middleware::from_fn_with_state(
            (state.companion.clone(), rx),
            authorize,
        ))
        .with_state(state)
}

async fn authorize(
    State((hub, mut stop)): State<(CompanionHub, watch::Receiver<bool>)>,
    request: Request,
    next: Next,
) -> Response {
    let mut headers = request.headers().get_all(header::AUTHORIZATION).iter();
    let given = headers
        .next()
        .and_then(|s| s.as_bytes().strip_prefix(b"Bearer "));
    let team = request.uri().path().starts_with("/api/team/inbox/")
        || matches!(
            request.uri().path(),
            "/api/team/post" | "/api/team/inbox" | "/api/team/check"
        );
    let token = if team {
        hub.team().token()
    } else {
        hub.prefs().remote_token
    };
    if headers.next().is_none()
        && given.zip(token).is_some_and(|(given, token)| {
            !token.is_empty() && bool::from(given.ct_eq(token.as_bytes()))
        })
    {
        return tokio::select! {
            biased;
            _ = stop.changed() => StatusCode::SERVICE_UNAVAILABLE.into_response(),
            response = next.run(request) => response,
        };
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
            let req = request(Method::POST, path, &auth, "{}");
            assert_eq!(remote.clone().oneshot(req).await.unwrap().status(), 404);
            for credential in [&limited, &auth] {
                let mut req = request(Method::POST, path, credential, "{}");
                req.headers_mut()
                    .insert(header::HOST, "localhost".parse().unwrap());
                assert_eq!(local.clone().oneshot(req).await.unwrap().status(), 403);
            }
        }
    }
    for path in ["/api/team/inbox", "/api/team/post", "/api/team/check"] {
        for (credential, expected) in [(&auth, 401), (&limited, 200)] {
            let body = json!({"bot":uuid::Uuid::new_v4().to_string(),"doing":"hello"}).to_string();
            let req = request(Method::POST, path, credential, &body);
            assert_eq!(
                remote.clone().oneshot(req).await.unwrap().status(),
                expected
            );
        }
    }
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
