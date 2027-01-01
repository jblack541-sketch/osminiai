use crate::companion::CompanionHub;
use crate::demo::run_dashboard_demo;
use crate::error::OsMiniError;
use crate::kernel::Kernel;
use crate::skills::{self, Skill};
use crate::updater::UpdateHub;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{Html, IntoResponse, Response};
use axum::Json;
use futures_util::stream::{self, Stream, StreamExt};
use serde::Deserialize;
use serde_json::{json, Value};
use std::convert::Infallible;
use std::time::Duration;
use tokio::sync::broadcast;

const DASHBOARD_HTML: &str = include_str!("ui.html");

#[derive(Clone)]
pub struct DashboardState {
    pub kernel: Kernel,
    pub companion: CompanionHub,
    pub updater: UpdateHub,
    pub signin: crate::signin_stream::SignInManager,
}

#[derive(Debug, Deserialize)]
pub struct SessionQuery {
    pub session: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct VfsQuery {
    pub session: Option<String>,
    pub path: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct SnapshotDiffQuery {
    pub session: Option<String>,
    pub id: String,
    pub right: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct ActivityQuery {
    pub session: Option<String>,
    pub limit: Option<usize>,
}

#[derive(Debug, Deserialize)]
pub struct VfsWriteBody {
    pub session: Option<String>,
    pub path: String,
    pub content: String,
}

#[derive(Debug, Deserialize)]
pub struct SnapshotCreateBody {
    pub session: Option<String>,
    pub name: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct SnapshotRollbackBody {
    pub session: Option<String>,
    pub id: String,
}

#[derive(Debug, Deserialize)]
pub struct DemoBody {
    pub session: Option<String>,
    pub pace_ms: Option<u64>,
}

#[derive(Debug, Deserialize)]
pub struct SkillRunBody {
    #[serde(default)]
    pub ensure_session: bool,
    pub session: Option<String>,
    #[serde(default)]
    pub vars: Value,
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Debug, Deserialize)]
pub struct SkillExportQuery {
    pub name: Option<String>,
}

pub async fn ui_page() -> Response {
    let mut response = Html(
        DASHBOARD_HTML
            .replace(
                "</head>",
                concat!(
                    "<style>\n",
                    include_str!("ui_shell.css"),
                    "\n</style><style>\n",
                    include_str!("watch_ui.css"),
                    "\n</style></head>"
                ),
            )
            .replace("/* picture picker */", include_str!("chat_pictures.js"))
            .replace("/* share actions */", include_str!("share_actions.js"))
            .replace(
                "/* owner token */",
                &crate::bots::proposals::owner_page_token()
                    .map(|t| format!("window.__osminiaiOwnerToken={};", serde_json::to_string(t).unwrap_or_default()))
                    .unwrap_or_default(),
            )
            .replace(
                "</body>",
                concat!(
                    "<script>\n",
                    include_str!("modal_jobs_ui.js"),
                    "\n</script><script>\n",
                    include_str!("ui_shell.js"),
                    "\n</script><script>\n",
                    include_str!("watch_ui.js"),
                    "\n</script></body>"
                ),
            ),
    )
    .into_response();
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; connect-src 'self'; img-src 'self' data:; media-src 'self' data:; frame-src 'self'; base-uri 'none'; form-action 'none'",
        ),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

pub async fn status(
    State(state): State<DashboardState>,
    Query(query): Query<SessionQuery>,
) -> Response {
    match status_value(&state.kernel, query.session.as_deref()) {
        Ok(value) => Json(value).into_response(),
        Err(err) => api_error(err),
    }
}

pub async fn sessions(State(state): State<DashboardState>) -> Json<Value> {
    Json(json!({
        "default_session": state.kernel.default_session(),
        "sessions": state.kernel.list_sessions(),
    }))
}

pub async fn vfs_list(
    State(state): State<DashboardState>,
    Query(query): Query<VfsQuery>,
) -> Response {
    let session = session_id(&state.kernel, query.session.as_deref());
    let path = query.path.as_deref().unwrap_or(".");
    match state.kernel.vfs_list(&session, path) {
        Ok(entries) => {
            Json(json!({ "session": session, "path": path, "entries": entries })).into_response()
        }
        Err(err) => api_error(err),
    }
}

pub async fn vfs_tree(
    State(state): State<DashboardState>,
    Query(query): Query<SessionQuery>,
) -> Response {
    let session = session_id(&state.kernel, query.session.as_deref());
    match tree_entries(&state.kernel, &session) {
        Ok(entries) => Json(json!({ "session": session, "entries": entries })).into_response(),
        Err(err) => api_error(err),
    }
}

pub async fn vfs_read(
    State(state): State<DashboardState>,
    Query(query): Query<VfsQuery>,
) -> Response {
    let session = session_id(&state.kernel, query.session.as_deref());
    let Some(path) = query.path.as_deref() else {
        return api_error(OsMiniError::Invalid("missing path".into()));
    };
    match state.kernel.vfs_read(&session, path) {
        Ok(bytes) => {
            let (content, encoding) = match String::from_utf8(bytes.clone()) {
                Ok(text) => (text, "utf8"),
                Err(_) => (hex::encode(&bytes), "hex"),
            };
            Json(json!({
                "session": session,
                "path": path,
                "content": content,
                "encoding": encoding,
                "bytes": bytes.len(),
            }))
            .into_response()
        }
        Err(err) => api_error(err),
    }
}

pub async fn vfs_write(
    State(state): State<DashboardState>,
    Json(body): Json<VfsWriteBody>,
) -> Response {
    let session = session_id(&state.kernel, body.session.as_deref());
    // The synchronous approval gate waits on a Condvar. Never occupy a runtime
    // worker while the owner needs that runtime to list/decide the approval.
    let kernel = state.kernel.clone();
    let write_session = session.clone();
    let path = body.path.clone();
    let result = tokio::task::spawn_blocking(move || {
        kernel.vfs_write(&write_session, &path, body.content.as_bytes())
    })
    .await;
    match result {
        Ok(Ok(())) => {
            Json(json!({ "ok": true, "session": session, "path": body.path })).into_response()
        }
        Ok(Err(err)) => api_error(err),
        Err(err) => (StatusCode::INTERNAL_SERVER_ERROR, err.to_string()).into_response(),
    }
}

pub async fn vfs_delete(
    State(state): State<DashboardState>,
    Query(query): Query<VfsQuery>,
) -> Response {
    let session = session_id(&state.kernel, query.session.as_deref());
    let Some(path) = query.path.as_deref() else {
        return api_error(OsMiniError::Invalid("missing path".into()));
    };
    let kernel = state.kernel.clone();
    let delete_session = session.clone();
    let delete_path = path.to_owned();
    match tokio::task::spawn_blocking(move || kernel.vfs_delete(&delete_session, &delete_path)).await {
        Ok(Ok(())) => Json(json!({ "ok": true, "session": session, "path": path })).into_response(),
        Ok(Err(err)) => api_error(err),
        Err(err) => (StatusCode::INTERNAL_SERVER_ERROR, err.to_string()).into_response(),
    }
}

pub async fn snapshots_list(
    State(state): State<DashboardState>,
    Query(query): Query<SessionQuery>,
) -> Response {
    let session = session_id(&state.kernel, query.session.as_deref());
    match state.kernel.snapshot_list(&session) {
        Ok(snapshots) => {
            Json(json!({ "session": session, "snapshots": snapshots })).into_response()
        }
        Err(err) => api_error(err),
    }
}

pub async fn snapshots_create(
    State(state): State<DashboardState>,
    Json(body): Json<SnapshotCreateBody>,
) -> Response {
    let session = session_id(&state.kernel, body.session.as_deref());
    match state
        .kernel
        .snapshot_create_named(&session, body.name.as_deref())
        .await
    {
        Ok(meta) => {
            Json(json!({ "ok": true, "session": session, "snapshot": meta })).into_response()
        }
        Err(err) => api_error(err),
    }
}

pub async fn snapshots_diff(
    State(state): State<DashboardState>,
    Query(query): Query<SnapshotDiffQuery>,
) -> Response {
    let session = session_id(&state.kernel, query.session.as_deref());
    let right = query.right.as_deref().unwrap_or("WORKSPACE");
    match state.kernel.snapshot_diff(&session, &query.id, right) {
        Ok(diff) => Json(json!({
            "session": session,
            "left": query.id,
            "right": right,
            "diff": diff,
        }))
        .into_response(),
        Err(err) => api_error(err),
    }
}

pub async fn snapshots_rollback(
    State(state): State<DashboardState>,
    Json(body): Json<SnapshotRollbackBody>,
) -> Response {
    let session = session_id(&state.kernel, body.session.as_deref());
    match state.kernel.snapshot_rollback(&session, &body.id) {
        Ok(meta) => {
            Json(json!({ "ok": true, "session": session, "snapshot": meta })).into_response()
        }
        Err(err) => api_error(err),
    }
}

pub async fn activity(
    State(state): State<DashboardState>,
    Query(query): Query<ActivityQuery>,
) -> Response {
    let session = session_id(&state.kernel, query.session.as_deref());
    let limit = query.limit.unwrap_or(80).clamp(1, 500);
    let events = state.kernel.activity_recent(limit);
    let tasks = state.kernel.task_list(Some(&session));
    match state.kernel.memory_search(&session, None, None, None) {
        Ok(memory) => Json(json!({
            "session": session,
            "events": events,
            "tasks": tasks,
            "memory": memory,
        }))
        .into_response(),
        Err(err) => api_error(err),
    }
}

#[cfg(test)]
pub(crate) async fn activity_events(state: DashboardState) -> Vec<crate::activity::ActivityEvent> {
    let response = activity(
        State(state),
        Query(ActivityQuery {
            session: None,
            limit: Some(50),
        }),
    )
    .await;
    assert!(response.status().is_success());
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let mut data: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    serde_json::from_value(data["events"].take()).unwrap()
}

pub async fn events_sse(
    State(state): State<DashboardState>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let history = state.kernel.activity_recent(50);
    let rx = state.kernel.subscribe_activity();
    let stream = stream::unfold((history, rx, 0usize), |(history, mut rx, idx)| async move {
        if idx < history.len() {
            let event = sse_event(&history[idx]);
            return Some((Ok(event), (history, rx, idx + 1)));
        }
        loop {
            match rx.recv().await {
                Ok(item) => return Some((Ok(sse_event(&item)), (history, rx, idx))),
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => return None,
            }
        }
    });
    let mut shutdown = state.companion.subscribe_shutdown();
    let stream = stream.take_until(async move {
        let _ = shutdown.wait_for(|stopped| *stopped).await;
    });
    Sse::new(stream).keep_alive(KeepAlive::new().interval(Duration::from_secs(15)))
}

pub async fn demo(State(state): State<DashboardState>, Json(body): Json<DemoBody>) -> Response {
    let session = session_id(&state.kernel, body.session.as_deref());
    let pace_ms = body.pace_ms.unwrap_or(180).min(2_000);
    match run_dashboard_demo(&state.kernel, &session, pace_ms).await {
        Ok(report) => Json(json!({ "ok": true, "report": report })).into_response(),
        Err(err) => api_error(err),
    }
}

pub async fn skills_list(State(state): State<DashboardState>) -> Response {
    match state.kernel.skills_list() {
        Ok(skills) => Json(json!({ "ok": true, "skills": skills })).into_response(),
        Err(err) => api_error(err),
    }
}

pub async fn skills_get(State(state): State<DashboardState>, Path(name): Path<String>) -> Response {
    match state.kernel.skills_get(&name) {
        Ok(skill) => Json(json!({ "ok": true, "skill": skill })).into_response(),
        Err(err) => api_error(err),
    }
}

pub async fn skills_save(State(state): State<DashboardState>, Json(body): Json<Value>) -> Response {
    let parsed = if body.get("skill").is_some() {
        skills::parse_skill_value(body["skill"].clone())
    } else if let Some(raw) = body.get("json").and_then(|v| v.as_str()) {
        skills::parse_skill_json(raw)
    } else {
        skills::parse_skill_value(body)
    };
    match parsed.and_then(|skill: Skill| state.kernel.skills_save(skill)) {
        Ok(skill) => Json(json!({ "ok": true, "skill": skill })).into_response(),
        Err(err) => api_error(err),
    }
}

pub async fn skills_remove(
    State(state): State<DashboardState>,
    Path(name): Path<String>,
) -> Response {
    match state.kernel.skills_remove(&name) {
        Ok(skill) => Json(json!({ "ok": true, "skill": skill })).into_response(),
        Err(err) => api_error(err),
    }
}

pub async fn skills_import(
    State(state): State<DashboardState>,
    Json(body): Json<Value>,
) -> Response {
    let overwrite = body
        .get("overwrite")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let dry_run = body
        .get("dry_run")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let result = state.kernel.skills_import_value(body, overwrite, dry_run);
    Json(json!({
        "ok": result.errors.is_empty(),
        "imported": result.imported,
        "skipped": result.skipped,
        "errors": result.errors,
        "dry_run": result.dry_run,
        "overwrite": result.overwrite,
    }))
    .into_response()
}

pub async fn skills_export(
    State(state): State<DashboardState>,
    Query(query): Query<SkillExportQuery>,
) -> Response {
    match state.kernel.skills_export(query.name.as_deref()) {
        Ok(bundle) => {
            let filename = query
                .name
                .as_deref()
                .map(|name| format!("{name}.json"))
                .unwrap_or_else(|| "osminiai-skills.json".into());
            let body = serde_json::to_vec_pretty(&bundle).unwrap_or_else(|_| b"{}".to_vec());
            let mut response = Response::new(body.into());
            let headers = response.headers_mut();
            headers.insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/json; charset=utf-8"),
            );
            headers.insert(
                header::CONTENT_DISPOSITION,
                HeaderValue::from_str(&format!("attachment; filename=\"{filename}\""))
                    .unwrap_or_else(|_| HeaderValue::from_static("attachment")),
            );
            response
        }
        Err(err) => api_error(err),
    }
}

pub async fn skills_run(
    State(state): State<DashboardState>,
    Path(name): Path<String>,
    Json(body): Json<SkillRunBody>,
) -> Response {
    let session = session_id(&state.kernel, body.session.as_deref());
    let vars = match skills::vars_from_json(&body.vars) {
        Ok(vars) => vars,
        Err(err) => return api_error(err),
    };
    if body.ensure_session {
        if let Err(err) = state
            .kernel
            .ensure_session(&session, crate::config::Capabilities::all())
        {
            return api_error(err);
        }
    }
    match state
        .kernel
        .skills_run(&session, &name, vars, body.dry_run)
        .await
    {
        Ok(result) => Json(json!({ "ok": result.ok, "result": result })).into_response(),
        Err(err) => api_error(err),
    }
}

#[derive(serde::Deserialize, Default)]
pub struct ToolsCatalogQuery {
    #[serde(default)]
    pub rescan: Option<String>,
}

pub async fn tools_catalog(
    State(state): State<DashboardState>,
    Query(query): Query<ToolsCatalogQuery>,
) -> Json<Value> {
    let rescan = matches!(query.rescan.as_deref(), Some("1") | Some("true"));
    let home = state.kernel.config().home.clone();
    let tools = tokio::task::spawn_blocking(move || crate::tools::catalog_status_with(&home, rescan))
        .await
        .unwrap_or_default();
    let programs = tokio::task::spawn_blocking(move || crate::tool_detect::detect_all(false))
        .await
        .unwrap_or_default();
    Json(json!({ "ok": true, "tools": tools, "programs": programs }))
}

pub async fn tools_list(State(state): State<DashboardState>) -> Json<Value> {
    Json(json!({ "ok": true, "tools": state.kernel.tools_list() }))
}

pub async fn tools_use_detected(
    State(state): State<DashboardState>,
    Json(body): Json<Value>,
) -> Response {
    let name = body.get("name").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let home = state.kernel.config().home.clone();
    let result = tokio::task::spawn_blocking(move || crate::tools::use_detected_tool(&home, &name))
        .await
        .unwrap_or_else(|e| Err(crate::error::OsMiniError::Invalid(e.to_string())));
    match result {
        Ok(value) => Json(value).into_response(),
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": err.to_string() })),
        )
            .into_response(),
    }
}

pub async fn tools_install(
    State(state): State<DashboardState>,
    Json(body): Json<Value>,
) -> Response {
    let req = crate::tools::InstallRequest {
        name: body
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        url: body
            .get("url")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string()),
        sha256: body
            .get("sha256")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string()),
        bin: body
            .get("bin")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string()),
        system: body
            .get("system")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        dry_run: body
            .get("dry_run")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        allow_http: body
            .get("allow_http")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        cli_system_flag: false,
    };
    match state.kernel.tools_install(req).await {
        Ok(result) => Json(json!({ "ok": result.ok, "result": result })).into_response(),
        Err(err) => api_error(err),
    }
}

pub async fn tools_remove(
    State(state): State<DashboardState>,
    Path(name): Path<String>,
) -> Response {
    match state.kernel.tools_remove(&name) {
        Ok(tool) => Json(json!({ "ok": true, "tool": tool })).into_response(),
        Err(err) => api_error(err),
    }
}

pub async fn companion_get(State(state): State<DashboardState>) -> Json<Value> {
    state.companion.refresh_from_kernel(&state.kernel);
    Json(state.companion.api_value())
}

pub async fn update_status(
    State(state): State<DashboardState>,
    headers: axum::http::HeaderMap,
) -> Response {
    if !localhost_request(&headers) {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({ "ok": false, "error": "update controls are localhost-only" })),
        )
            .into_response();
    }
    Json(state.updater.api_value()).into_response()
}

pub async fn update_check(
    State(state): State<DashboardState>,
    headers: axum::http::HeaderMap,
) -> Response {
    if !localhost_request(&headers) {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({ "ok": false, "error": "update controls are localhost-only" })),
        )
            .into_response();
    }
    match state.updater.check_now().await {
        Ok(_) => Json(state.updater.api_value()).into_response(),
        Err(err) => {
            let mut value = state.updater.api_value();
            if let Some(obj) = value.as_object_mut() {
                obj.insert("ok".into(), json!(false));
                obj.insert("error".into(), json!(err.to_string()));
            }
            (StatusCode::BAD_GATEWAY, Json(value)).into_response()
        }
    }
}

pub async fn update_install(
    State(state): State<DashboardState>,
    headers: axum::http::HeaderMap,
) -> Response {
    if !localhost_request(&headers) {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({ "ok": false, "error": "update controls are localhost-only" })),
        )
            .into_response();
    }
    match state.updater.install_latest().await {
        Ok(_) => Json(state.updater.api_value()).into_response(),
        Err(err) => {
            let mut value = state.updater.api_value();
            if let Some(obj) = value.as_object_mut() {
                obj.insert("ok".into(), json!(false));
                obj.insert("error".into(), json!(err.to_string()));
            }
            (StatusCode::BAD_GATEWAY, Json(value)).into_response()
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct UpdateConfigBody {
    pub auto_update: Option<bool>,
}

pub async fn update_config(
    State(state): State<DashboardState>,
    headers: axum::http::HeaderMap,
    Json(body): Json<UpdateConfigBody>,
) -> Response {
    if !localhost_request(&headers) {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({ "ok": false, "error": "update controls are localhost-only" })),
        )
            .into_response();
    }
    if let Some(auto_update) = body.auto_update {
        state.updater.set_auto_update(auto_update);
    }
    Json(state.updater.api_value()).into_response()
}

#[derive(Debug, Deserialize)]
pub struct CompanionBody {
    pub visible: Option<bool>,
    pub bubble: Option<bool>,
    pub talking_summary: Option<bool>,
    pub speak_team_replies: Option<bool>,
    pub voice_engine: Option<crate::companion::hub::VoiceEngine>,
}

#[derive(Deserialize)]
pub struct AgentQuery {
    agent: Option<String>,
}

pub async fn companion_status(
    State(state): State<DashboardState>,
    headers: axum::http::HeaderMap,
    method: axum::http::Method,
    Query(query): Query<AgentQuery>,
    body: axum::body::Bytes,
) -> Response {
    if !localhost_request(&headers) {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({"ok":false,"error":"localhost only"})),
        )
            .into_response();
    }
    apply_companion_status(State(state), headers, method, Query(query), None, body).await
}

pub(crate) async fn apply_companion_status(
    State(state): State<DashboardState>,
    headers: axum::http::HeaderMap,
    method: axum::http::Method,
    Query(query): Query<AgentQuery>,
    peer: Option<axum::Extension<axum::extract::ConnectInfo<std::net::SocketAddr>>>,
    body: axum::body::Bytes,
) -> Response {
    let invalid = |error: String| {
        (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok":false,"error":error})),
        )
            .into_response()
    };
    let mut input = if method == axum::http::Method::DELETE && body.is_empty() {
        json!({})
    } else {
        if method == axum::http::Method::POST
            && !headers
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
            return invalid("expected Content-Type application/json".into());
        }
        match serde_json::from_slice::<Value>(&body) {
            Ok(value) if value.is_object() => value,
            _ => return invalid("expected a JSON object".into()),
        }
    };
    if method == axum::http::Method::DELETE {
        input["clear"] = json!(true);
        if let Some(agent) = query.agent {
            input["agent"] = json!(agent);
        }
    }
    let source = peer.map_or_else(|| "local".into(), |p| format!("remote {}", p.0.0.ip()));
    match state.companion.report_from(&state.kernel, input, &source) {
        Ok(value) => Json(value).into_response(),
        Err(error) => invalid(error),
    }
}

pub async fn companion_set(
    State(state): State<DashboardState>,
    headers: axum::http::HeaderMap,
    Json(body): Json<CompanionBody>,
) -> Response {
    if !localhost_request(&headers) {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({ "ok": false, "error": "companion controls are localhost-only" })),
        )
            .into_response();
    }
    if let Some(visible) = body.visible {
        state.companion.set_visible(visible);
    }
    if let Some(engine)=body.voice_engine {state.companion.set_voice_engine(engine);}
    if let Some(on)=body.speak_team_replies {state.companion.set_speak_team_replies(on);}
    if let Some(on) = body.talking_summary {
        state.companion.set_talking_summary(on);
    }
    if let Some(bubble) = body.bubble {
        state.companion.set_bubble(bubble);
    }
    state.companion.refresh_from_kernel(&state.kernel);
    Json(state.companion.api_value()).into_response()
}

pub async fn shutdown(
    State(state): State<DashboardState>,
    headers: axum::http::HeaderMap,
) -> Response {
    if !localhost_request(&headers) {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({ "ok": false, "error": "shutdown is localhost-only" })),
        )
            .into_response();
    }
    state.companion.request_shutdown();
    Json(json!({ "ok": true, "stopping": true })).into_response()
}

pub(crate) fn localhost_request(headers: &axum::http::HeaderMap) -> bool {
    let Some(host) = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
    else {
        return false;
    };
    let host_only = if let Some(rest) = host.strip_prefix('[') {
        rest.split(']').next().unwrap_or(rest)
    } else {
        host.rsplit_once(':').map(|(name, _)| name).unwrap_or(host)
    };
    host_only.eq_ignore_ascii_case("localhost") || host_only == "127.0.0.1" || host_only == "::1"
}

pub async fn connect(State(_state): State<DashboardState>) -> Json<Value> {
    let binary = std::env::current_exe()
        .ok()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "osminiai".into());
    let snippet = json!({
        "mcpServers": {
            "osminiai": {
                "command": binary,
                "args": ["mcp"]
            }
        }
    });
    let pretty = serde_json::to_string_pretty(&snippet).unwrap_or_else(|_| snippet.to_string());
    Json(json!({
        "binary": binary,
        "cursor": pretty,
        "claude_desktop": pretty,
        "stdio": "osminiai mcp",
        "http": "osminiai serve --bind 127.0.0.1:7420",
    }))
}

fn status_value(kernel: &Kernel, session: Option<&str>) -> crate::error::Result<Value> {
    let session = session_id(kernel, session);
    kernel.session(&session)?;
    let files = kernel.workspace_file_count(&session).unwrap_or(0);
    let snapshots = kernel.snapshot_list(&session).map(|s| s.len()).unwrap_or(0);
    let tasks = kernel.task_list(Some(&session)).len();
    let memory_keys = kernel
        .memory_search(&session, None, None, None)
        .map(|m| m.len())
        .unwrap_or(0);
    let adapters = kernel.adapters_list();
    let detected = adapters.iter().filter(|a| a.available).count();
    Ok(json!({
        "ok": true,
        "name": "OSminiAI",
        "version": env!("CARGO_PKG_VERSION"),
        "boot_ms": kernel.boot_ms(),
        "boot_us": kernel.boot_us(),
        "uptime_ms": kernel.uptime_ms(),
        "default_session": kernel.default_session(),
        "session": session,
        "sessions": kernel.list_sessions(),
        "counts": {
            "files": files,
            "snapshots": snapshots,
            "tasks": tasks,
            "memory_keys": memory_keys,
            "adapters_detected": detected,
            "adapters_total": adapters.len(),
            "skills": kernel.skills_list().map(|s| s.len()).unwrap_or(0),
        },
        "adapters": adapters,
        "mounts": kernel.mounts_list(),
        "adapter_timeouts": kernel.adapter_timeouts(),
    }))
}

fn tree_entries(kernel: &Kernel, session: &str) -> crate::error::Result<Vec<crate::vfs::FileStat>> {
    let mut entries = Vec::new();
    for path in kernel.vfs_glob(session, "**")? {
        entries.push(kernel.vfs_stat(session, &path)?);
    }
    entries.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(entries)
}

fn session_id(kernel: &Kernel, session: Option<&str>) -> String {
    session
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| kernel.default_session())
        .to_string()
}

fn sse_event(event: &crate::activity::ActivityEvent) -> Event {
    Event::default()
        .id(event.id.to_string())
        .event("activity")
        .json_data(event)
        .unwrap_or_else(|_| Event::default().data("{}"))
}

#[derive(Debug, Deserialize)]
pub struct RecorderSaveBody {
    pub name: String,
    pub path: Option<String>,
    pub description: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct ApprovalDecideBody {
    pub decision: String,
}

#[derive(Debug, Deserialize)]
pub struct ApprovalConfigBody {
    pub enabled: Option<bool>,
    pub timeout_ms: Option<u64>,
}

#[derive(Debug, Deserialize)]
pub struct LocalAiConfigBody {
    pub enabled: Option<bool>,
    pub auto_detect: Option<bool>,
    pub endpoint: Option<String>,
    pub model: Option<String>,
    pub timeout_ms: Option<u64>,
}

#[derive(Debug, Deserialize)]
pub struct LocalAiSummarizeBody {
    pub text: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct PageMapBody {
    pub session: Option<String>,
    pub url: Option<String>,
    pub html_path: Option<String>,
    pub timeout_ms: Option<u64>,
}

pub async fn recorder_status(State(state): State<DashboardState>) -> Json<Value> {
    Json(json!({ "ok": true, "recorder": state.kernel.recorder().status() }))
}

pub async fn recorder_start(State(state): State<DashboardState>) -> Json<Value> {
    Json(json!({ "ok": true, "recorder": state.kernel.recorder().start() }))
}

pub async fn recorder_stop(State(state): State<DashboardState>) -> Json<Value> {
    Json(json!({ "ok": true, "recorder": state.kernel.recorder().stop() }))
}

pub async fn recorder_save(
    State(state): State<DashboardState>,
    Json(body): Json<RecorderSaveBody>,
) -> Response {
    let path = match crate::recorder::SessionRecorder::agent_skill_path(
        &state.kernel.config().home, &body.name, body.path.as_deref(),
    ) {
        Ok(path) => path,
        Err(err) => return api_error(err),
    };
    match state.kernel.recorder().export_to_path(
        &body.name,
        &path,
        body.description.as_deref(),
    ) {
        Ok(skill) => {
            let _ = state.kernel.skills_save(skill.clone());
            Json(json!({ "ok": true, "path": path, "skill": skill })).into_response()
        }
        Err(err) => api_error(err),
    }
}

pub async fn approvals_list(State(state): State<DashboardState>) -> Json<Value> {
    Json(json!({
        "ok": true,
        "config": state.kernel.approvals().config(),
        "pending": state.kernel.approvals().pending(),
        "items": state.kernel.approvals().list(),
        "alert": state.kernel.approval_alert(),
    }))
}

pub async fn approvals_config(
    State(state): State<DashboardState>,
    Json(body): Json<ApprovalConfigBody>,
) -> Response {
    if let Some(enabled) = body.enabled {
        if let Err(err) = state.kernel.approvals().set_enabled(enabled) {
            return api_error(err);
        }
    }
    if let Some(timeout_ms) = body.timeout_ms {
        if let Err(err) = state.kernel.approvals().set_timeout_ms(timeout_ms) {
            return api_error(err);
        }
    }
    Json(json!({ "ok": true, "config": state.kernel.approvals().config() })).into_response()
}

pub async fn approvals_decide(
    State(state): State<DashboardState>,
    Path(id): Path<String>,
    Json(body): Json<ApprovalDecideBody>,
) -> Response {
    let decision = match body.decision.as_str() {
        "allow" | "approve" => crate::approvals::ApprovalDecision::Allow,
        "undo" => crate::approvals::ApprovalDecision::Undo,
        _ => crate::approvals::ApprovalDecision::Deny,
    };
    match state.kernel.approvals().decide(&id, decision) {
        Ok(item) => {
            if decision == crate::approvals::ApprovalDecision::Undo {
                if let Some((session, snap)) = state.kernel.approvals().last_snapshot() {
                    let _ = state.kernel.snapshot_rollback(&session, &snap);
                }
            }
            if item.kind == "paid_cloud_media" {
                if decision == crate::approvals::ApprovalDecision::Allow {
                    let state_bg = state.clone();
                    let id_bg = id.clone();
                    tokio::spawn(async move {
                        let _ = crate::cloud_media::resume_approved_paid_media_job(
                            &state_bg, &id_bg,
                        )
                        .await;
                    });
                } else {
                    crate::cloud_media::discard_pending_paid_media_job(&id);
                }
            }
            Json(json!({ "ok": true, "item": item })).into_response()
        }
        Err(err) => api_error(err),
    }
}

pub async fn local_ai_status(State(state): State<DashboardState>) -> Json<Value> {
    Json(json!({ "ok": true, "local_ai": state.kernel.local_ai().status().await }))
}

pub async fn local_ai_config(
    State(state): State<DashboardState>,
    Json(body): Json<LocalAiConfigBody>,
) -> Response {
    let mut config = state.kernel.local_ai().config();
    if let Some(enabled) = body.enabled {
        config.enabled = enabled;
    }
    if let Some(auto_detect) = body.auto_detect {
        config.auto_detect = auto_detect;
    }
    if let Some(endpoint) = body.endpoint {
        config.endpoint = endpoint;
    }
    if let Some(model) = body.model {
        config.model = model;
    }
    if let Some(timeout_ms) = body.timeout_ms {
        config.timeout_ms = timeout_ms.max(200);
    }
    match state.kernel.local_ai().save_config(&config) {
        Ok(()) => Json(json!({ "ok": true, "config": config })).into_response(),
        Err(err) => api_error(err),
    }
}

pub async fn local_ai_summarize(
    State(state): State<DashboardState>,
    Json(body): Json<LocalAiSummarizeBody>,
) -> Json<Value> {
    let text = body.text.unwrap_or_else(|| {
        state
            .kernel
            .activity_recent(8)
            .into_iter()
            .map(|event| event.message)
            .collect::<Vec<_>>()
            .join("; ")
    });
    Json(json!({
        "ok": true,
        "summary": state.kernel.local_ai().summarize(&text).await
    }))
}

pub async fn browser_page_map(
    State(state): State<DashboardState>,
    Json(body): Json<PageMapBody>,
) -> Response {
    let session = session_id(&state.kernel, body.session.as_deref());
    let mut args = json!({});
    if let Some(url) = body.url {
        args["url"] = json!(url);
    }
    if let Some(html_path) = body.html_path {
        args["html_path"] = json!(html_path);
    }
    if let Some(timeout_ms) = body.timeout_ms {
        args["timeout_ms"] = json!(timeout_ms);
    }
    match state
        .kernel
        .adapter_run(&session, "headless_browser_page_map", args)
        .await
    {
        Ok(result) => Json(json!({ "ok": true, "result": result })).into_response(),
        Err(err) => api_error(err),
    }
}

fn api_error(err: OsMiniError) -> Response {
    let status = match &err {
        OsMiniError::NotFound(_) => StatusCode::NOT_FOUND,
        OsMiniError::Permission(_) | OsMiniError::PathEscape(_) | OsMiniError::Policy(_) => {
            StatusCode::FORBIDDEN
        }
        OsMiniError::Invalid(_) => StatusCode::BAD_REQUEST,
        OsMiniError::Conflict(_) => StatusCode::CONFLICT,
        OsMiniError::Timeout(_) | OsMiniError::Limit(_) | OsMiniError::OutOfFuel => {
            StatusCode::UNPROCESSABLE_ENTITY
        }
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    };
    (
        status,
        Json(json!({ "ok": false, "error": err.to_string() })),
    )
        .into_response()
}
