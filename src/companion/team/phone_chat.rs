//! Unified phone agent chat and compact Watch endpoints for the redesigned Mini app.
//!
//! Security model:
//! - Every route under `/api/phone/chat/*` and `/api/phone/watch` requires the scoped
//!   `phone_token` and rejects agent processes/headers (`phone::owner`).
//! - Private built-in agents (`agent.private || is_effective_private`) are hidden from the
//!   unified agent list and refused with 403 unless the owner explicitly granted host-side
//!   phone control (`osminiai host phone-control allow`).
//! - Approving or denying a built-in agent's pending tool call requires `phone::owner_control`
//!   plus an explicit `confirm` token (`approve:<id>` or `deny:<id>`), matching
//!   `/api/phone/approvals/{id}/decide`.
//! - Media downloads (`/api/phone/chat/media?path=...`) only serve regular files strictly
//!   inside the OSminiAI home or default workspace and block secret/config files.
use super::phone::{confirmed, owner, owner_control, refuse, vet_upload, Denied, Out};
use super::*;
use axum::extract::Query;
use axum::http::HeaderMap;
use serde::Deserialize;
use std::collections::HashSet;
use std::path::{Component, Path as FsPath, PathBuf};

const PRIVATE_AGENT_DISABLED_MSG: &str =
    "Private agents stay on your computer until phone control is enabled. Turn it on with `osminiai host phone-control allow` or in Host settings.";

fn is_image_ext(name: &str) -> bool {
    matches!(
        name.rsplit_once('.')
            .map(|(_, e)| e.to_ascii_lowercase())
            .as_deref(),
        Some("png" | "jpg" | "jpeg" | "gif" | "webp")
    )
}

fn is_video_ext(name: &str) -> bool {
    matches!(
        name.rsplit_once('.')
            .map(|(_, e)| e.to_ascii_lowercase())
            .as_deref(),
        Some("mp4" | "webm" | "mov" | "mkv")
    )
}

fn encode_query_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for b in path.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

fn enrich_message_media(msg: &mut Value) {
    let Some(files) = msg.get("files").and_then(|v| v.as_array()).cloned() else {
        return;
    };
    let mut media_items = Vec::new();
    for f in files {
        let Some(p) = f.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        let name = FsPath::new(p)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(p)
            .to_string();
        let img = is_image_ext(&name);
        let vid = is_video_ext(&name);
        media_items.push(json!({
            "name": name,
            "path": p,
            "image": img,
            "video": vid,
            "url": format!("/api/phone/chat/media?path={}", encode_query_path(p)),
        }));
    }
    if !media_items.is_empty() {
        msg["media_items"] = json!(media_items);
    }
}

fn guard_private_agent(
    s: &DashboardState,
    headers: &HeaderMap,
    agent_id: &str,
) -> std::result::Result<(), Denied> {
    let home = &s.kernel.config().home;
    let is_private = crate::bots::phone_agent_is_private(home, agent_id)
        .map_err(|(code, Json(v))| (code, Json(json!({"ok": false, "error": v["error"]}))))?;
    if is_private {
        owner_control(s, headers)
            .map_err(|_| refuse(StatusCode::FORBIDDEN, PRIVATE_AGENT_DISABLED_MSG))?;
    }
    Ok(())
}

/// GET /api/phone/chat/agents: unified list of built-in agents + Team-connected bots.
pub(crate) async fn list_agents(State(s): State<DashboardState>, headers: HeaderMap) -> Out {
    owner(&s, &headers)?;
    let home = s.kernel.config().home.clone();
    let allow_private = crate::host::phone_control_allowed(&home);
    let (mut unified, hidden_private) = crate::bots::phone_list_agents(&home, allow_private)
        .map_err(|(code, Json(v))| (code, Json(json!({"ok": false, "error": v["error"]}))))?;

    // Merge Team-connected bots into the same list so the phone shows one agent home.
    if let Ok(Json(team_data)) = view(State(s.clone())).await {
        let posts = team_data["posts"].as_array().cloned().unwrap_or_default();
        let messages = team_data["messages"].as_array().cloned().unwrap_or_default();
        let runs = team_data["runs"].as_array().cloned().unwrap_or_default();
        let mut bot_names: Vec<String> = team_data["bots"]
            .as_object()
            .map(|m| m.keys().cloned().collect())
            .unwrap_or_default();
        bot_names.sort();
        for bot in bot_names {
            let last_post = posts
                .iter()
                .rev()
                .find(|p| p["bot"].as_str() == Some(bot.as_str()));
            let last_msg = messages
                .iter()
                .rev()
                .find(|m| m["bot"].as_str() == Some(bot.as_str()));
            let post_at = last_post.and_then(|p| p["at"].as_i64()).unwrap_or(0);
            let msg_at = last_msg.and_then(|m| m["at"].as_i64()).unwrap_or(0);
            let (last_line, updated_at) = if post_at >= msg_at {
                (
                    last_post
                        .and_then(|p| p["text"].as_str())
                        .unwrap_or("")
                        .trim()
                        .to_string(),
                    post_at,
                )
            } else {
                (
                    last_msg
                        .and_then(|m| m["text"].as_str())
                        .unwrap_or("")
                        .trim()
                        .to_string(),
                    msg_at,
                )
            };
            let needs_you = posts
                .iter()
                .rev()
                .find(|p| p["bot"].as_str() == Some(bot.as_str()))
                .and_then(|p| p["needs_you"].as_bool())
                .unwrap_or(false);
            let running = runs.iter().any(|r| {
                r["agent"].as_str() == Some(bot.as_str()) && r["status"].as_str() == Some("running")
            });
            let status = if needs_you {
                "needs_you"
            } else if running {
                "working"
            } else {
                "ready"
            };
            unified.push(json!({
                "id": bot,
                "kind": "team",
                "name": bot,
                "description": "Connected bot",
                "model": "team",
                "tool_mode": "team",
                "private": false,
                "busy": running,
                "status": status,
                "needs_you": needs_you,
                "last_line": last_line.chars().take(140).collect::<String>(),
                "updated_at": updated_at,
            }));
        }
    }

    Ok(Json(json!({
        "ok": true,
        "agents": unified,
        "phone_control_allowed": allow_private,
        "private_agents_hidden": hidden_private,
    })))
}

/// GET /api/phone/chat/builtin/{id}/messages: history, pending approvals, media jobs & choices.
pub(crate) async fn builtin_messages(
    State(s): State<DashboardState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Out {
    owner(&s, &headers)?;
    guard_private_agent(&s, &headers, &id)?;
    let home = s.kernel.config().home.clone();
    let mut snap = crate::bots::phone_agent_snapshot(&home, &id)
        .map_err(|(code, Json(v))| (code, Json(json!({"ok": false, "error": v["error"]}))))?;

    if let Some(arr) = snap["messages"].as_array_mut() {
        for m in arr.iter_mut() {
            enrich_message_media(m);
        }
    }

    // Reuse the exact desktop media jobs + media choices query.
    let Json(media_data) = crate::local_models::api_media_jobs(
        State(s.clone()),
        Query(crate::local_models::MediaJobsQuery {
            agent_id: Some(id.clone()),
        }),
    )
    .await;

    // Include gate approvals (e.g. paid-cloud approvals) when phone control is allowed.
    let gate_approvals: Vec<Value> = if crate::host::phone_control_allowed(&home) {
        s.kernel
            .approvals()
            .pending()
            .into_iter()
            .map(|a| {
                let mut v = json!(a);
                v["source"] = json!("gate");
                v["paid"] = json!(v["kind"].as_str() == Some("paid_cloud"));
                v
            })
            .collect()
    } else {
        vec![]
    };

    Ok(Json(json!({
        "ok": true,
        "agent": snap["agent"],
        "messages": snap["messages"],
        "pending_approval": snap["pending_approval"],
        "pending_gate_approvals": gate_approvals,
        "media_jobs": media_data["jobs"],
        "media_choices": media_data["media_choices"],
    })))
}

#[derive(Deserialize)]
pub(crate) struct PhoneChatAttachment {
    name: String,
    #[serde(default)]
    data_base64: String,
}

#[derive(Deserialize)]
pub(crate) struct PhoneChatSend {
    #[serde(default)]
    message: String,
    #[serde(default)]
    files: Vec<PhoneChatAttachment>,
}

/// POST /api/phone/chat/builtin/{id}/send: send text + optional photos/files to a built-in agent.
pub(crate) async fn builtin_send(
    State(s): State<DashboardState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<PhoneChatSend>,
) -> Out {
    owner(&s, &headers)?;
    guard_private_agent(&s, &headers, &id)?;
    if body.files.len() > 4 {
        return Err(refuse(StatusCode::BAD_REQUEST, "Attach at most 4 files."));
    }

    let mut saved_paths: Vec<String> = Vec::new();
    let mut total_bytes: usize = 0;
    let home = s.kernel.config().home.clone();
    let upload_dir = home.join("phone-chat-uploads");

    for att in &body.files {
        let bytes = STANDARD
            .decode(att.data_base64.trim())
            .map_err(|_| refuse(StatusCode::BAD_REQUEST, "Invalid file encoding."))?;
        total_bytes = total_bytes.saturating_add(bytes.len());
        if total_bytes > 8 * 1024 * 1024 {
            return Err(refuse(
                StatusCode::PAYLOAD_TOO_LARGE,
                "Attachments must be 8 MB or smaller in total.",
            ));
        }
        vet_upload(&att.name, &bytes).map_err(|code| match code {
            StatusCode::UNSUPPORTED_MEDIA_TYPE => refuse(
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "That file type is not allowed from the phone.",
            ),
            _ => refuse(StatusCode::BAD_REQUEST, "Invalid attachment."),
        })?;
        std::fs::create_dir_all(&upload_dir)
            .map_err(|_| refuse(StatusCode::INTERNAL_SERVER_ERROR, "Could not save file."))?;
        let clean = safe_name(&att.name);
        let stamp = format!("{}-{clean}", uuid::Uuid::new_v4().simple());
        let dest = upload_dir.join(&stamp);
        std::fs::write(&dest, &bytes)
            .map_err(|_| refuse(StatusCode::INTERNAL_SERVER_ERROR, "Could not save file."))?;
        // Also copy into the default session workspace under phone-uploads/ if available.
        if let Ok(session) = s.kernel.session(s.kernel.default_session()) {
            let ws_dir = session.vfs.workspace().join("phone-uploads");
            if std::fs::create_dir_all(&ws_dir).is_ok() {
                let _ = std::fs::write(ws_dir.join(&clean), &bytes);
            }
        }
        saved_paths.push(dest.to_string_lossy().into_owned());
    }

    let mut prompt = body.message.trim().to_string();
    if prompt.is_empty() && !saved_paths.is_empty() {
        prompt = format!("Sent {} file(s) from phone.", saved_paths.len());
    } else if !saved_paths.is_empty() {
        let names: Vec<String> = body.files.iter().map(|f| safe_name(&f.name)).collect();
        prompt = format!("{prompt}

[Attached from phone: {}]", names.join(", "));
    }
    if prompt.is_empty() {
        return Err(refuse(StatusCode::BAD_REQUEST, "Write a message or attach a file."));
    }

    let Json(mut chat_res) =
        crate::bots::phone_agent_chat(s.clone(), id.clone(), prompt, saved_paths.clone())
            .await
            .map_err(|(code, Json(v))| {
                let msg = v["error"]
                    .as_str()
                    .unwrap_or("Could not reach agent.");
                refuse(code, msg)
            })?;

    // Return refreshed messages with enriched media URLs so the phone updates immediately.
    let mut snap = crate::bots::phone_agent_snapshot(&home, &id).unwrap_or_else(|_| json!({}));
    if let Some(arr) = snap["messages"].as_array_mut() {
        for m in arr.iter_mut() {
            enrich_message_media(m);
        }
    }
    if let Some(obj) = chat_res.as_object_mut() {
        obj.insert("ok".into(), json!(true));
        obj.insert("messages".into(), snap["messages"].clone());
    }
    Ok(Json(chat_res))
}

#[derive(Deserialize)]
pub(crate) struct BuiltinApproveBody {
    approval_id: String,
    #[serde(default)]
    decision: String,
    #[serde(default)]
    confirm: String,
}

/// POST /api/phone/chat/builtin/{id}/approve: approve or deny a built-in agent's pending tool call.
pub(crate) async fn builtin_approve(
    State(s): State<DashboardState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<BuiltinApproveBody>,
) -> Out {
    owner_control(&s, &headers)?;
    let approve = match body.decision.as_str() {
        "approve" => true,
        "deny" => false,
        _ => {
            return Err(refuse(
                StatusCode::BAD_REQUEST,
                "decision must be approve or deny",
            ))
        }
    };
    confirmed(&body.confirm, &body.decision, &body.approval_id)?;
    let Json(mut res) =
        crate::bots::phone_agent_approve(s.clone(), id.clone(), body.approval_id, approve)
            .await
            .map_err(|(code, Json(v))| {
                let msg = v["error"].as_str().unwrap_or("Approval failed.");
                refuse(code, msg)
            })?;
    if let Some(obj) = res.as_object_mut() {
        obj.insert("ok".into(), json!(true));
    }
    Ok(Json(res))
}

/// POST /api/phone/chat/media/generate: trigger or retry media generation from a choice card.
pub(crate) async fn media_generate(
    State(s): State<DashboardState>,
    headers: HeaderMap,
    Json(req): Json<crate::local_models::MediaGenerateRequest>,
) -> Response {
    if let Err(denied) = owner(&s, &headers) {
        return denied.into_response();
    }
    if let Some(ref agent_id) = req.agent_id {
        if !agent_id.trim().is_empty() {
            if let Err(denied) = guard_private_agent(&s, &headers, agent_id.trim()) {
                return denied.into_response();
            }
        }
    }
    crate::local_models::api_media_generate(State(s), Json(req)).await
}

#[derive(Deserialize)]
pub(crate) struct MediaQuery {
    path: String,
}

fn is_blocked_secret_path(p: &FsPath) -> bool {
    let lower = p.to_string_lossy().to_ascii_lowercase();
    let file_name = p
        .file_name()
        .and_then(|n| n.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    lower.contains(".secrets")
        || lower.contains("secrets.json")
        || matches!(
            file_name.as_str(),
            "agents.json" | "team.json" | "config.json" | ".env" | "credentials.json"
        )
        || file_name.ends_with(".key")
        || file_name.ends_with(".pem")
}

/// GET /api/phone/chat/media?path=...: serve an agent-generated media file or phone upload safely.
pub(crate) async fn media_file(
    State(s): State<DashboardState>,
    headers: HeaderMap,
    Query(q): Query<MediaQuery>,
) -> Response {
    if let Err(denied) = owner(&s, &headers) {
        return denied.into_response();
    }
    let raw = q.path.trim();
    if raw.is_empty() || raw.contains(' ') {
        return refuse(StatusCode::BAD_REQUEST, "Missing path").into_response();
    }
    let requested = PathBuf::from(raw);
    if requested
        .components()
        .any(|c| matches!(c, Component::ParentDir))
    {
        return refuse(StatusCode::FORBIDDEN, "Invalid media path").into_response();
    }

    let home = s.kernel.config().home.clone();
    let mut allowed_roots: Vec<PathBuf> = Vec::new();
    if let Ok(c) = std::fs::canonicalize(&home) {
        allowed_roots.push(c);
    }
    if let Ok(session) = s.kernel.session(s.kernel.default_session()) {
        if let Ok(c) = std::fs::canonicalize(session.vfs.workspace()) {
            allowed_roots.push(c);
        }
    }

    // Resolve relative paths against the default workspace or home.
    let candidate = if requested.is_absolute() {
        requested
    } else if let Ok(session) = s.kernel.session(s.kernel.default_session()) {
        let ws_cand = session.vfs.workspace().join(&requested);
        if ws_cand.is_file() {
            ws_cand
        } else {
            home.join(&requested)
        }
    } else {
        home.join(&requested)
    };

    let Ok(canon) = std::fs::canonicalize(&candidate) else {
        return refuse(StatusCode::NOT_FOUND, "Media file not found").into_response();
    };
    if !canon.is_file() || is_blocked_secret_path(&canon) {
        return refuse(StatusCode::FORBIDDEN, "Access denied").into_response();
    }
    if !allowed_roots.iter().any(|root| canon.starts_with(root)) {
        return refuse(StatusCode::FORBIDDEN, "Path outside OSminiAI workspace").into_response();
    }
    let Ok(bytes) = std::fs::read(&canon) else {
        return refuse(StatusCode::INTERNAL_SERVER_ERROR, "Could not read media file")
            .into_response();
    };
    let name = canon
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");
    let mime = super::phone::mime_for(name, is_image_ext(name));
    (
        [
            (header::CONTENT_TYPE, mime),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::CACHE_CONTROL, "private, max-age=300"),
        ],
        bytes,
    )
        .into_response()
}

/// GET /api/phone/watch: compact live activity list across all agents and active runs.
pub(crate) async fn watch(State(s): State<DashboardState>, headers: HeaderMap) -> Out {
    owner(&s, &headers)?;
    let home = s.kernel.config().home.clone();
    let allow_private = crate::host::phone_control_allowed(&home);
    let mut items: Vec<Value> = Vec::new();

    if let Ok((builtins, _)) = crate::bots::phone_list_agents(&home, allow_private) {
        for b in builtins {
            let status = b["status"].as_str().unwrap_or("ready");
            let step = if status == "needs_you" {
                b["pending_approval"]["tool"]
                    .as_str()
                    .map(|t| format!("Waiting for approval: {t}"))
                    .unwrap_or_else(|| "Waiting for your approval".into())
            } else if status == "working" {
                "Thinking and working on your request".into()
            } else {
                let last = b["last_line"].as_str().unwrap_or("");
                if last.is_empty() {
                    "Ready to chat".into()
                } else {
                    last.to_string()
                }
            };
            items.push(json!({
                "id": b["id"],
                "name": b["name"],
                "kind": "builtin",
                "status": status,
                "current_step": step,
                "busy": b["busy"],
                "needs_attention": b["needs_you"],
                "updated_at": 0,
            }));
        }
    }

    // Active companion runs and recent reporters.
    let mut seen_runs: HashSet<String> = HashSet::new();
    let runs: Vec<Value> = json!(*s.companion.runs().lock())
        .as_array()
        .cloned()
        .unwrap_or_default();
    for r in runs {
        let agent = r["agent"].as_str().unwrap_or("").to_string();
        if agent.is_empty() {
            continue;
        }
        seen_runs.insert(agent.clone());
        let st = r["status"].as_str().unwrap_or("idle");
        let task = r["task"].as_str().unwrap_or("");
        items.push(json!({
            "id": r["id"].as_str().unwrap_or(&agent),
            "name": agent,
            "kind": "run",
            "status": if st == "running" { "working" } else { "ready" },
            "current_step": if task.is_empty() { st.to_string() } else { task.to_string() },
            "busy": st == "running",
            "needs_attention": false,
            "updated_at": r["started"].as_i64().unwrap_or(0),
        }));
    }

    if let Ok(Json(team_data)) = view(State(s.clone())).await {
        let posts = team_data["posts"].as_array().cloned().unwrap_or_default();
        let bots = team_data["bots"]
            .as_object()
            .map(|m| m.keys().cloned().collect::<Vec<_>>())
            .unwrap_or_default();
        for bot in bots {
            if seen_runs.contains(&bot) {
                continue;
            }
            let last = posts
                .iter()
                .rev()
                .find(|p| p["bot"].as_str() == Some(bot.as_str()));
            let needs_you = last
                .and_then(|p| p["needs_you"].as_bool())
                .unwrap_or(false);
            let step = last
                .and_then(|p| p["text"].as_str())
                .map(|s| s.trim().chars().take(140).collect::<String>())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "Connected and ready".into());
            items.push(json!({
                "id": bot,
                "name": bot,
                "kind": "team",
                "status": if needs_you { "needs_you" } else { "ready" },
                "current_step": step,
                "busy": false,
                "needs_attention": needs_you,
                "updated_at": last.and_then(|p| p["at"].as_i64()).unwrap_or(0),
            }));
        }
    }

    Ok(Json(json!({
        "ok": true,
        "items": items,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::{Method, Request};
    use axum::routing::{get, post};
    use axum::Router;
    use tower::ServiceExt;

    async fn test_state() -> (tempfile::TempDir, DashboardState, String) {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().to_path_buf();
        let mut config = crate::config::KernelConfig::new(home.clone());
        config.memory_only = true;
        config.workers = 2;
        let kernel = crate::Kernel::boot(config).await.unwrap();
        let hub = crate::companion::CompanionHub::new(home.clone(), false).0;
        let state = DashboardState {
            kernel,
            companion: hub,
            updater: crate::updater::UpdateHub::new(home, false),
            signin: crate::signin_stream::SignInManager::new(),
        };
        let Json(inv) = phone_invite(State(state.clone())).await.unwrap();
        let token = inv["token"].as_str().unwrap().to_string();
        (dir, state, token)
    }

    fn phone_router(state: DashboardState) -> Router {
        Router::new()
            .route("/api/phone/chat/agents", get(list_agents))
            .route("/api/phone/chat/builtin/{id}/messages", get(builtin_messages))
            .route("/api/phone/chat/builtin/{id}/send", post(builtin_send))
            .route("/api/phone/chat/builtin/{id}/approve", post(builtin_approve))
            .route("/api/phone/chat/media", get(media_file))
            .route("/api/phone/watch", get(watch))
            .with_state(state)
    }

    async fn call_json(
        app: &Router,
        method: Method,
        uri: &str,
        token: Option<&str>,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut builder = Request::builder().method(method).uri(uri);
        if let Some(t) = token {
            builder = builder.header(header::AUTHORIZATION, format!("Bearer {t}"));
        }
        let req = if let Some(b) = body {
            builder
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(b.to_string()))
                .unwrap()
        } else {
            builder.body(Body::empty()).unwrap()
        };
        let resp = app.clone().oneshot(req).await.unwrap();
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), 2 * 1024 * 1024)
            .await
            .unwrap();
        let val = serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| json!({"raw": String::from_utf8_lossy(&bytes)}));
        (status, val)
    }

    #[tokio::test]
    async fn unified_agents_requires_phone_token_and_gates_private_agents() {
        let (_dir, state, token) = test_state().await;
        let app = phone_router(state.clone());

        // Missing token -> 403
        let (st, _) = call_json(&app, Method::GET, "/api/phone/chat/agents", None, None).await;
        assert_eq!(st, StatusCode::FORBIDDEN);

        // With phone token, phone_control OFF -> Workspace Assistant visible, Local Private hidden
        let (st, body) = call_json(&app, Method::GET, "/api/phone/chat/agents", Some(&token), None).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(body["ok"], true);
        assert_eq!(body["phone_control_allowed"], false);
        assert_eq!(body["private_agents_hidden"], 1);
        let agents = body["agents"].as_array().unwrap();
        assert!(agents.iter().any(|a| a["name"] == "Workspace Assistant" && a["kind"] == "builtin"));
        assert!(!agents.iter().any(|a| a["name"] == "Local Private"));

        // Enable phone control -> Local Private becomes visible
        crate::host::admin(
            &state.kernel.config().home,
            crate::host::Action::PhoneControl {
                state: crate::host::PhoneControl::Allow,
            },
        )
        .unwrap();
        let (st, body) = call_json(&app, Method::GET, "/api/phone/chat/agents", Some(&token), None).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(body["private_agents_hidden"], 0);
        let agents = body["agents"].as_array().unwrap();
        assert!(agents.iter().any(|a| a["name"] == "Local Private" && a["private"] == true));
    }

    #[tokio::test]
    async fn media_endpoint_serves_home_file_and_blocks_traversal_and_secrets() {
        let (dir, state, token) = test_state().await;
        let app = phone_router(state);

        // Write a valid PNG inside home/phone-chat-uploads
        let uploads = dir.path().join("phone-chat-uploads");
        std::fs::create_dir_all(&uploads).unwrap();
        let png = uploads.join("sample.png");
        let png_bytes: &[u8] = &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 0];
        std::fs::write(&png, png_bytes).unwrap();

        let uri = format!(
            "/api/phone/chat/media?path={}",
            encode_query_path(png.to_str().unwrap())
        );
        let req = Request::builder()
            .method(Method::GET)
            .uri(&uri)
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .body(Body::empty())
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(resp.headers().get(header::CONTENT_TYPE).unwrap(), "image/png");

        // Traversal blocked
        let (st, _) = call_json(
            &app,
            Method::GET,
            "/api/phone/chat/media?path=../../etc/passwd",
            Some(&token),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::FORBIDDEN);

        // agents.json blocked
        let agents_json = dir.path().join("agents").join("agents.json");
        std::fs::create_dir_all(agents_json.parent().unwrap()).unwrap();
        std::fs::write(&agents_json, "[]").unwrap();
        let (st, _) = call_json(
            &app,
            Method::GET,
            &format!(
                "/api/phone/chat/media?path={}",
                encode_query_path(agents_json.to_str().unwrap())
            ),
            Some(&token),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn watch_endpoint_lists_builtin_agents() {
        let (_dir, state, token) = test_state().await;
        let app = phone_router(state);
        let (st, body) = call_json(&app, Method::GET, "/api/phone/watch", Some(&token), None).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(body["ok"], true);
        let items = body["items"].as_array().unwrap();
        assert!(items.iter().any(|i| i["name"] == "Workspace Assistant" && i["kind"] == "builtin"));
    }

    #[tokio::test]
    async fn send_blocks_executable_attachment() {
        let (_dir, state, token) = test_state().await;
        let app = phone_router(state);
        let (_, list_body) = call_json(&app, Method::GET, "/api/phone/chat/agents", Some(&token), None).await;
        let id = list_body["agents"][0]["id"].as_str().unwrap().to_string();

        let (st, _) = call_json(
            &app,
            Method::POST,
            &format!("/api/phone/chat/builtin/{id}/send"),
            Some(&token),
            Some(json!({
                "message": "check this",
                "files": [{ "name": "bad.exe", "data_base64": STANDARD.encode(b"MZfake") }]
            })),
        )
        .await;
        assert_eq!(st, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    }
}
