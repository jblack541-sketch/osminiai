use crate::kernel::Kernel;
use crate::mcp::McpServer;
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{json, Value};
use std::net::SocketAddr;
use tower_http::cors::CorsLayer;
use tower_http::limit::RequestBodyLimitLayer;

#[derive(Clone)]
struct AppState {
    kernel: Kernel,
    mcp: McpServer,
}

pub async fn serve(kernel: Kernel, bind: &str) -> crate::error::Result<()> {
    let mcp = McpServer::new(kernel.clone());
    let state = AppState { kernel, mcp };
    let app = Router::new()
        .route("/health", get(health))
        .route("/mcp", post(mcp_endpoint))
        .route("/rpc", post(rpc_endpoint))
        .route("/v1/info", get(info))
        .route("/v1/adapters", get(adapters))
        .layer(RequestBodyLimitLayer::new(8 * 1024 * 1024))
        .layer(CorsLayer::permissive())
        .with_state(state);

    let addr: SocketAddr = bind
        .parse()
        .map_err(|e| crate::error::OsMiniError::Invalid(format!("invalid bind address: {e}")))?;
    let listener = tokio::net::TcpListener::bind(addr).await?;
    eprintln!("osminiai serving on http://{addr}  (MCP POST /mcp, JSON-RPC POST /rpc)");
    axum::serve(listener, app)
        .await
        .map_err(|e| crate::error::OsMiniError::Other(e.to_string()))?;
    Ok(())
}

async fn health() -> Json<Value> {
    Json(json!({"ok": true, "service": "osminiai"}))
}

async fn info(State(state): State<AppState>) -> Json<Value> {
    Json(json!({
        "name": "osminiai",
        "version": "1.0.0",
        "boot_ms": state.kernel.boot_ms(),
        "sessions": state.kernel.list_sessions(),
    }))
}

async fn adapters(State(state): State<AppState>) -> Json<Value> {
    Json(json!({ "adapters": state.kernel.adapters_list() }))
}

async fn mcp_endpoint(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    match state.mcp.handle_value(body).await {
        Some(value) => (StatusCode::OK, Json(value)),
        None => (StatusCode::ACCEPTED, Json(json!({}))),
    }
}

async fn rpc_endpoint(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    mcp_endpoint(State(state), Json(body)).await
}
