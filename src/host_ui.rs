use crate::{
    dashboard::{localhost_request, DashboardState},
    host,
    signin_stream::{CloseRequest, FrameQuery, InputRequest, StartRequest},
};
use axum::{
    extract::{ConnectInfo, Query, Request, State},
    http::{HeaderMap, StatusCode},
    middleware::Next,
    response::{Html, IntoResponse, Response},
    Json,
};
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::path::Path;

const SECURITY_HEADERS: [(&str, &str); 2] = [
    ("x-frame-options", "DENY"),
    ("cache-control", "no-store"),
];

#[test]
fn host_page_exposes_phone_control_grant() {
    let html = include_str!("host.html");
    assert!(html.contains("<h2>Phone / Pairing</h2>"));
    assert!(html.contains("type=\"checkbox\" id=\"phoneControl\""));
    assert!(html.contains("Allow paired phone approvals and agent controls"));
    assert!(html.contains("$('phoneControl').checked=Boolean(p.phone_control)"));
    assert!(html.contains("$('phoneControl').onchange=e=>send({action:'phone_control',state:e.target.checked?'allow':'revoke'})"));
    assert!(html.contains("fetch('/api/host',{method:'POST'"));
    assert!(html.contains("'X-Host-Key':$('key').value.trim()"));
}

// Checked at the destination so redirects, DNS aliases and nonstandard ports
// cannot turn the built-in fetcher or headless browser into dashboard clients.
pub async fn exclude_agents(req: Request, next: Next) -> Result<Response, StatusCode> {
    let h = req.headers();
    if h.contains_key("x-osminiai-agent")
        || h.get_all("user-agent")
            .iter()
            .any(|v| v.to_str().unwrap_or_default().to_ascii_lowercase().contains("osminiai-agent"))
    {
        return Err(StatusCode::FORBIDDEN);
    }
    let path = req.uri().path();
    let is_protected_post = req.method() == "POST"
        && (path.starts_with("/api/approvals")
            || path == "/api/local-models/install"
            || path == "/api/local-models/install/cancel"
            || path == "/api/local-models/prefs"
            || path == "/api/local-models/comfyui-dir"
            || path == "/api/local-models/media/generate"
            || path == "/api/local-models/media/cancel"
            || path == "/api/local-models/media/custom-workflow"
            || path == "/api/local-models/cloud-media/config");
    let is_protected_delete = req.method() == "DELETE"
        && path.starts_with("/api/local-models/media/custom-workflow/");
    if is_protected_post || is_protected_delete {
        if h.contains_key("x-osminiai-team")
            || !localhost_request(h)
            || req
                .extensions()
                .get::<ConnectInfo<SocketAddr>>()
                .is_some_and(|p| !p.0.ip().is_loopback())
            || h.get("origin").is_some_and(|v| {
                let host = h
                    .get("host")
                    .and_then(|hv| hv.to_str().ok())
                    .unwrap_or_default();
                v != format!("http://{host}").as_str()
            })
        {
            return Err(StatusCode::FORBIDDEN);
        }
    }
    Ok(next.run(req).await)
}

#[cfg(test)]
mod exclude_agents_tests {
    use super::exclude_agents;
    use axum::{
        body::Body,
        extract::ConnectInfo,
        http::{Request, StatusCode},
        middleware,
        routing::{delete, post},
        Router,
    };
    use std::net::SocketAddr;
    use tower::ServiceExt;

    fn test_app() -> Router {
        Router::new()
            .route("/api/local-models/install", post(|| async { StatusCode::OK }))
            .route(
                "/api/local-models/install/cancel",
                post(|| async { StatusCode::OK }),
            )
            .route("/api/local-models/prefs", post(|| async { StatusCode::OK }))
            .route(
                "/api/local-models/comfyui-dir",
                post(|| async { StatusCode::OK }),
            )
            .route(
                "/api/local-models/media/generate",
                post(|| async { StatusCode::OK }),
            )
            .route(
                "/api/local-models/media/cancel",
                post(|| async { StatusCode::OK }),
            )
            .route(
                "/api/local-models/media/custom-workflow",
                post(|| async { StatusCode::OK }),
            )
            .route(
                "/api/local-models/media/custom-workflow/{name}",
                delete(|| async { StatusCode::OK }),
            )
            .route(
                "/api/local-models/cloud-media/config",
                post(|| async { StatusCode::OK }),
            )
            .layer(middleware::from_fn(exclude_agents))
    }

    #[tokio::test]
    async fn local_models_mutating_posts_reject_remote_bad_origin_team_and_agent_headers() {
        for (method, path) in [
            ("POST", "/api/local-models/install"),
            ("POST", "/api/local-models/install/cancel"),
            ("POST", "/api/local-models/prefs"),
            ("POST", "/api/local-models/comfyui-dir"),
            ("POST", "/api/local-models/media/generate"),
            ("POST", "/api/local-models/media/cancel"),
            ("POST", "/api/local-models/media/custom-workflow"),
            ("DELETE", "/api/local-models/media/custom-workflow/my-wf"),
            ("POST", "/api/local-models/cloud-media/config"),
        ] {
            // 1. Valid localhost + matching Origin + loopback peer -> 200 OK.
            let mut ok_req = Request::builder()
                .method(method)
                .uri(path)
                .header("host", "127.0.0.1:7000")
                .header("origin", "http://127.0.0.1:7000")
                .body(Body::empty())
                .unwrap();
            ok_req
                .extensions_mut()
                .insert(ConnectInfo("127.0.0.1:54321".parse::<SocketAddr>().unwrap()));
            let ok_res = test_app().oneshot(ok_req).await.unwrap();
            assert_eq!(ok_res.status(), StatusCode::OK, "valid {method} request failed for {path}");

            // 2. Remote peer ConnectInfo -> 403 Forbidden.
            let mut remote_req = Request::builder()
                .method(method)
                .uri(path)
                .header("host", "127.0.0.1:7000")
                .header("origin", "http://127.0.0.1:7000")
                .body(Body::empty())
                .unwrap();
            remote_req
                .extensions_mut()
                .insert(ConnectInfo("10.0.0.9:54321".parse::<SocketAddr>().unwrap()));
            let remote_res = test_app().oneshot(remote_req).await.unwrap();
            assert_eq!(
                remote_res.status(),
                StatusCode::FORBIDDEN,
                "remote peer must be blocked for {method} {path}"
            );

            // 3. Non-loopback Host -> 403 Forbidden.
            let bad_host = Request::builder()
                .method(method)
                .uri(path)
                .header("host", "192.168.1.50:7000")
                .header("origin", "http://192.168.1.50:7000")
                .body(Body::empty())
                .unwrap();
            assert_eq!(
                test_app().oneshot(bad_host).await.unwrap().status(),
                StatusCode::FORBIDDEN,
                "non-loopback host must be blocked for {method} {path}"
            );

            // 4. Bad Origin -> 403 Forbidden.
            let bad_origin = Request::builder()
                .method(method)
                .uri(path)
                .header("host", "127.0.0.1:7000")
                .header("origin", "http://evil.example")
                .body(Body::empty())
                .unwrap();
            assert_eq!(
                test_app().oneshot(bad_origin).await.unwrap().status(),
                StatusCode::FORBIDDEN,
                "bad Origin must be blocked for {method} {path}"
            );

            // 5. Agent header -> 403 Forbidden.
            let agent_hdr = Request::builder()
                .method(method)
                .uri(path)
                .header("host", "127.0.0.1:7000")
                .header("origin", "http://127.0.0.1:7000")
                .header("x-osminiai-agent", "1")
                .body(Body::empty())
                .unwrap();
            assert_eq!(
                test_app().oneshot(agent_hdr).await.unwrap().status(),
                StatusCode::FORBIDDEN,
                "agent header must be blocked for {method} {path}"
            );

            // 6. Team header -> 403 Forbidden.
            let team_hdr = Request::builder()
                .method(method)
                .uri(path)
                .header("host", "127.0.0.1:7000")
                .header("origin", "http://127.0.0.1:7000")
                .header("x-osminiai-team", "1")
                .body(Body::empty())
                .unwrap();
            assert_eq!(
                test_app().oneshot(team_hdr).await.unwrap().status(),
                StatusCode::FORBIDDEN,
                "team header must be blocked for {method} {path}"
            );
        }
    }
}

fn local(peer: SocketAddr, h: &HeaderMap) -> Result<(), StatusCode> {
    if peer.ip().is_loopback() && localhost_request(h) {
        Ok(())
    } else {
        Err(StatusCode::FORBIDDEN)
    }
}

fn authorize_host_request(
    home: &Path,
    peer: SocketAddr,
    h: &HeaderMap,
    require_origin: bool,
) -> Result<(), (StatusCode, String)> {
    let forbidden = || {
        (
            StatusCode::FORBIDDEN,
            "Local access and current dashboard key required".into(),
        )
    };
    if std::env::var_os(crate::native::AGENT_MARKER).is_some() {
        return Err(forbidden());
    }
    local(peer, h).map_err(|_| forbidden())?;
    let key = h.get("x-host-key").ok_or_else(forbidden)?;
    let host_header = h
        .get("host")
        .and_then(|v| v.to_str().ok())
        .ok_or_else(forbidden)?;
    let origin = format!("http://{host_header}");
    let hash = std::fs::read(home.join("host-key.json"))
        .ok()
        .and_then(|b| serde_json::from_slice::<String>(&b).ok())
        .ok_or_else(forbidden)?;
    use subtle::ConstantTimeEq;
    if !bool::from(
        hash.as_bytes()
            .ct_eq(host::digest(key.as_bytes()).as_bytes()),
    ) {
        return Err(forbidden());
    }
    if require_origin {
        if h.get("origin").is_none_or(|o| o != origin.as_str()) {
            return Err(forbidden());
        }
    } else if let Some(o) = h.get("origin") {
        if o != origin.as_str() {
            return Err(forbidden());
        }
    }
    Ok(())
}

fn secured_json(status: StatusCode, body: Value) -> Response {
    (status, SECURITY_HEADERS, Json(body)).into_response()
}

pub async fn page(
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    h: HeaderMap,
) -> Result<impl IntoResponse, StatusCode> {
    local(peer, &h)?;
    Ok((SECURITY_HEADERS, Html(include_str!("host.html"))))
}

pub async fn handle(
    State(state): State<DashboardState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    h: HeaderMap,
    Json(action): Json<host::Action>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let home = state.kernel.config().home.clone();
    authorize_host_request(&home, peer, &h, true)?;
    if let host::Action::ForgetLogins { session } = &action {
        state.signin.close_for_profile_session(session).await;
        state.kernel.close_login(session).await;
    }
    tokio::task::spawn_blocking(move || host::admin(&home, action))
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .map(Json)
        .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))
}

pub async fn signin_start(
    State(state): State<DashboardState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    h: HeaderMap,
    Json(req): Json<StartRequest>,
) -> Response {
    let home = state.kernel.config().home.clone();
    if let Err((status, msg)) = authorize_host_request(&home, peer, &h, true) {
        return secured_json(status, json!({"ok": false, "error": msg}));
    }
    // Release any warm browser pool holding this session's login profile first.
    state.kernel.close_login(&req.session).await;
    match state.signin.start(&home, &req.session, &req.url).await {
        Ok(resp) => secured_json(StatusCode::OK, json!(resp)),
        Err(err) => {
            let status = match err {
                crate::OsMiniError::Invalid(_) => StatusCode::BAD_REQUEST,
                crate::OsMiniError::NotFound(_) => StatusCode::NOT_FOUND,
                crate::OsMiniError::Permission(_) => StatusCode::FORBIDDEN,
                _ => StatusCode::INTERNAL_SERVER_ERROR,
            };
            secured_json(status, json!({"ok": false, "error": err.to_string()}))
        }
    }
}

pub async fn signin_frame(
    State(state): State<DashboardState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    h: HeaderMap,
    Query(query): Query<FrameQuery>,
) -> Response {
    let home = state.kernel.config().home.clone();
    if let Err((status, msg)) = authorize_host_request(&home, peer, &h, false) {
        return secured_json(status, json!({"ok": false, "error": msg}));
    }
    let frame = state.signin.frame(&query.session_id).await;
    secured_json(StatusCode::OK, json!(frame))
}

pub async fn signin_input(
    State(state): State<DashboardState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    h: HeaderMap,
    Json(req): Json<InputRequest>,
) -> Response {
    let home = state.kernel.config().home.clone();
    if let Err((status, msg)) = authorize_host_request(&home, peer, &h, true) {
        return secured_json(status, json!({"ok": false, "error": msg}));
    }
    match state.signin.input(req).await {
        Ok(url) => secured_json(StatusCode::OK, json!({"ok": true, "url": url})),
        Err(err) => {
            let status = match err {
                crate::OsMiniError::Invalid(_) | crate::OsMiniError::Limit(_) => {
                    StatusCode::BAD_REQUEST
                }
                crate::OsMiniError::NotFound(_) => StatusCode::NOT_FOUND,
                _ => StatusCode::INTERNAL_SERVER_ERROR,
            };
            secured_json(status, json!({"ok": false, "error": err.to_string()}))
        }
    }
}

pub async fn signin_close(
    State(state): State<DashboardState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    h: HeaderMap,
    Json(req): Json<CloseRequest>,
) -> Response {
    let home = state.kernel.config().home.clone();
    if let Err((status, msg)) = authorize_host_request(&home, peer, &h, true) {
        return secured_json(status, json!({"ok": false, "error": msg}));
    }
    let closed = state.signin.close(req.session_id.as_deref()).await;
    secured_json(StatusCode::OK, json!({"ok": true, "closed": closed}))
}
