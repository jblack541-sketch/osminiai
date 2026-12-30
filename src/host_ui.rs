use crate::{
    dashboard::{localhost_request, DashboardState},
    host,
};
use axum::{
    extract::{ConnectInfo, Request, State},
    http::{HeaderMap, StatusCode},
    middleware::Next,
    response::{Html, Response},
    Json,
};
use serde_json::Value;
use std::net::SocketAddr;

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
    if req.uri().path().starts_with("/api/approvals") && req.method() == "POST" {
        if !localhost_request(h)
            || req
                .extensions()
                .get::<ConnectInfo<SocketAddr>>()
                .is_some_and(|p| !p.0.ip().is_loopback())
            || h.get("origin").is_some_and(|v| {
                v != format!("http://{}", h["host"].to_str().unwrap_or_default()).as_str()
            })
        {
            return Err(StatusCode::FORBIDDEN);
        }
    }
    Ok(next.run(req).await)
}
fn local(peer: SocketAddr, h: &HeaderMap) -> Result<(), StatusCode> {
    if peer.ip().is_loopback() && localhost_request(h) {
        Ok(())
    } else {
        Err(StatusCode::FORBIDDEN)
    }
}
pub async fn page(
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    h: HeaderMap,
) -> Result<impl axum::response::IntoResponse, StatusCode> {
    local(peer, &h)?;
    Ok((
        [("x-frame-options", "DENY"), ("cache-control", "no-store")],
        Html(include_str!("host.html")),
    ))
}
pub async fn handle(
    State(state): State<DashboardState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    h: HeaderMap,
    Json(action): Json<host::Action>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let forbidden = || {
        (
            StatusCode::FORBIDDEN,
            "Local access and current dashboard key required".into(),
        )
    };
    if std::env::var_os(crate::native::AGENT_MARKER).is_some() {
        return Err(forbidden());
    }
    local(peer, &h).map_err(|_| forbidden())?;
    let home = state.kernel.config().home.clone();
    let key = h.get("x-host-key").ok_or_else(forbidden)?;
    let origin = format!("http://{}", h["host"].to_str().unwrap_or_default());
    let hash = std::fs::read(home.join("host-key.json"))
        .ok()
        .and_then(|b| serde_json::from_slice::<String>(&b).ok())
        .ok_or_else(forbidden)?;
    use subtle::ConstantTimeEq;
    if !bool::from(
        hash.as_bytes()
            .ct_eq(host::digest(key.as_bytes()).as_bytes()),
    ) || h.get("origin").is_none_or(|o| o != origin.as_str())
    {
        return Err(forbidden());
    }
    if let host::Action::ForgetLogins { session } = &action {
        state.kernel.close_login(session).await;
    }
    tokio::task::spawn_blocking(move || host::admin(&home, action))
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .map(Json)
        .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))
}
