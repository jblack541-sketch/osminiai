use crate::companion::{CompanionHub, CompanionRuntime};
use crate::dashboard::{self, DashboardState};
use crate::kernel::Kernel;
use crate::mcp::McpServer;
use crate::updater::{self, UpdateHub};
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::middleware::{self, Next};
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{json, Value};
use std::net::{IpAddr, SocketAddr};
use tower_http::cors::CorsLayer;
use tower_http::limit::RequestBodyLimitLayer;

#[derive(Clone)]
struct AppState {
    kernel: Kernel,
    mcp: McpServer,
}

#[derive(Clone)]
pub struct ServeOptions {
    pub bind: String,
    pub open_browser: bool,
    pub fallback_ports: bool,
    pub dashboard_banner: bool,
    pub launch_mini: bool,
    pub check_updates: bool,
    pub idle_timeout_secs: Option<u64>,
    pub ready_tx: Option<std::sync::mpsc::Sender<std::net::SocketAddr>>,
    pub native_focus: Option<std::sync::Arc<dyn Fn(crate::companion::hub::Focus) + Send + Sync>>,
}

impl ServeOptions {
    pub fn daemon(bind: impl Into<String>) -> Self {
        Self {
            bind: bind.into(),
            open_browser: false,
            fallback_ports: false,
            dashboard_banner: false,
            launch_mini: false,
            check_updates: false,
            idle_timeout_secs: None,
            ready_tx: None,
            native_focus: None,
        }
    }
}

pub fn router(kernel: Kernel) -> Router {
    let home = kernel.config().home.clone();
    let (hub, _) = CompanionHub::new(home.clone(), false);
    let updater = UpdateHub::new(home, false);
    router_with(kernel, hub, updater)
}

pub fn router_with(kernel: Kernel, hub: CompanionHub, updater: UpdateHub) -> Router {
    router_with_signin(
        kernel,
        hub,
        updater,
        crate::signin_stream::SignInManager::new(),
    )
}

pub fn router_with_signin(
    kernel: Kernel,
    hub: CompanionHub,
    updater: UpdateHub,
    signin: crate::signin_stream::SignInManager,
) -> Router {
    hub.team().attach_kernel(kernel.clone());
    updater.attach_companion(hub.clone());
    let mcp = McpServer::new(kernel.clone()).with_companion(hub.clone());
    let state = AppState {
        kernel: kernel.clone(),
        mcp,
    };
    let dashboard_state = DashboardState {
        kernel,
        companion: hub.clone(),
        updater,
        signin,
    };
    let remote = crate::companion::remote::control;
    use crate::companion::launch::{agents, coders, launch, update_agent};
    // Keep token controls outside the permissive CORS layer.
    use crate::companion::team;
    let controls = Router::new()
        .merge(crate::agent::api::routes())
        .merge(crate::bots::routes())
        .merge(crate::watch::routes())
        .merge(crate::modal_jobs::routes())
        .merge(crate::servers::routes())
        .route("/api/watchdog",get(crate::watchdog::get).post(crate::watchdog::update))
        .route("/api/watchdog/test",post(crate::watchdog::test))
        .route("/api/watchdog/dismiss",post(crate::watchdog::dismiss))
        .route("/api/team",get(team::view).post(team::settings))
        .route("/api/team/heartbeat",post(team::heartbeat))
        .route("/api/team/post",post(team::post).layer(axum::extract::DefaultBodyLimit::max(12 * 1024 * 1024)))
        .route("/api/team/check",post(team::check))
        .route("/api/team/context",get(team::context::owner))
        .route("/api/team/context-settings",post(team::context::configure))
        .route("/api/team/inbox",get(team::archive::active).post(team::local_inbox))
        .route("/api/team/inbox/{op}",get(team::archive::list).post(team::archive::action))
        .route("/api/team/message",post(team::send).layer(axum::extract::DefaultBodyLimit::max(12 * 1024 * 1024)))
        .route("/api/team/file/{id}",get(team::file))
        .route("/api/team/route",post(team::route))
        .route("/api/team/routes",get(team::routes))
        .route("/api/team/wake",post(team::wake::control))
        .route("/api/team/wake-self",post(team::wake::register_self))
        .route("/ui/mini-chat",get(team::chat_page))
        .route("/api/team/chat",get(team::chat))
        .route("/api/team/mini",get(team::mini).post(team::focus))
        .route("/api/team/invite",post(team::invite))
        .route("/api/team/phone-invite",post(team::phone_invite))
        .route("/api/team/tailnet",post(team::tailnet))
        .route("/api/team/tts",post(team::tts))
        .route("/api/team/open",post(team::open))
        .route_layer(middleware::from_fn(team::local_only))
        .route("/api/companion/agents", get(agents).post(update_agent))
        .route("/api/companion/auth", get(crate::companion::auth::list).post(crate::companion::auth::start))
        .route("/api/companion/auth/status", get(crate::companion::auth::status))
        .route("/api/companion/connect", get(crate::connect::list).post(crate::connect::connect))
        .route("/api/companion/disconnect", post(crate::connect::disconnect))
        .route("/api/companion/install", get(crate::companion::install::list).post(crate::companion::install::start))
        .route("/api/companion/install/status", get(crate::companion::install::status))
        .route("/api/companion/launch", get(coders).post(launch))
        .route("/api/companion/custom", post(crate::companion::launch::save_custom))
        .route("/api/companion/runs", get(crate::companion::launch::list))
        .route("/api/companion/runs/{id}/log", get(crate::companion::launch::log))
        .route("/api/companion/runs/{id}/stop", post(crate::companion::launch::stop))
        .route_layer(middleware::from_fn(crate::companion::launch::local))
        .route("/host", get(crate::host_ui::page))
        .route("/api/host", post(crate::host_ui::handle))
        .route("/api/host/signin/start", post(crate::host_ui::signin_start))
        .route("/api/host/signin/frame", get(crate::host_ui::signin_frame))
        .route("/api/host/signin/input", post(crate::host_ui::signin_input))
        .route("/api/host/signin/close", post(crate::host_ui::signin_close))
        .route("/api/companion/remote", get(remote).post(remote))
        .with_state(dashboard_state.clone());
    let dashboard = Router::new()
        .route("/", get(dashboard::ui_page))
        .route("/ui", get(dashboard::ui_page))
        .route("/ui/", get(dashboard::ui_page))
        .route("/v1/status", get(dashboard::status))
        .route("/v1/sessions", get(dashboard::sessions))
        .route("/v1/vfs", get(dashboard::vfs_list))
        .route("/v1/vfs/tree", get(dashboard::vfs_tree))
        .route(
            "/v1/vfs/file",
            get(dashboard::vfs_read)
                .post(dashboard::vfs_write)
                .delete(dashboard::vfs_delete),
        )
        .route(
            "/v1/snapshots",
            get(dashboard::snapshots_list).post(dashboard::snapshots_create),
        )
        .route("/v1/snapshots/diff", get(dashboard::snapshots_diff))
        .route(
            "/v1/snapshots/rollback",
            post(dashboard::snapshots_rollback),
        )
        .route("/v1/activity", get(dashboard::activity))
        .route("/api/activity", get(dashboard::activity))
        .route("/v1/events", get(dashboard::events_sse))
        .route("/v1/demo", post(dashboard::demo))
        .route("/v1/connect", get(dashboard::connect))
        .route(
            "/api/companion/status",
            post(dashboard::companion_status).delete(dashboard::companion_status),
        )
        .route(
            "/api/companion",
            get(dashboard::companion_get).post(dashboard::companion_set),
        )
        .route("/api/shutdown", post(dashboard::shutdown))
        .route("/api/update/status", get(dashboard::update_status))
        .route("/api/update/check", post(dashboard::update_check))
        .route("/api/update/install", post(dashboard::update_install))
        .route("/api/update/config", post(dashboard::update_config))
        .route(
            "/v1/skills",
            get(dashboard::skills_list).post(dashboard::skills_save),
        )
        .route("/v1/skills/import", post(dashboard::skills_import))
        .route("/v1/skills/export", get(dashboard::skills_export))
        .route(
            "/v1/skills/{name}",
            get(dashboard::skills_get).delete(dashboard::skills_remove),
        )
        .route("/v1/skills/{name}/run", post(dashboard::skills_run))
        .route("/v1/tools/catalog", get(dashboard::tools_catalog))
        .route("/v1/tools", get(dashboard::tools_list))
        .route("/v1/tools/install", post(dashboard::tools_install))
        .route("/v1/tools/use-detected", post(dashboard::tools_use_detected))
        .route(
            "/v1/tools/{name}",
            axum::routing::delete(dashboard::tools_remove),
        )
        .route("/api/recorder/status", get(dashboard::recorder_status))
        .route("/api/recorder/start", post(dashboard::recorder_start))
        .route("/api/recorder/stop", post(dashboard::recorder_stop))
        .route("/api/recorder/save", post(dashboard::recorder_save))
        .route("/api/recorder/export", post(dashboard::recorder_save))
        .route(
            "/api/approvals",
            get(dashboard::approvals_list).post(dashboard::approvals_config),
        )
        .route(
            "/api/approvals/{id}/decide",
            post(dashboard::approvals_decide),
        )
        .route(
            "/api/local-ai/status",
            get(dashboard::local_ai_status).post(dashboard::local_ai_config),
        )
        .route(
            "/api/local-ai/summarize",
            post(dashboard::local_ai_summarize),
        )
        .route("/api/local-ai/config", post(dashboard::local_ai_config))
        .route(
            "/api/local-models/recommendations",
            get(crate::local_models::api_recommendations),
        )
        .route(
            "/api/local-models/route",
            post(crate::local_models::api_route),
        )
        .route(
            "/api/local-models/prefs",
            post(crate::local_models::api_prefs),
        )
        .route(
            "/api/local-models/install",
            post(crate::local_models::api_install),
        )
        .route(
            "/api/local-models/install/status",
            get(crate::local_models::api_install_status),
        )
        .route(
            "/api/local-models/install/cancel",
            post(crate::local_models::api_install_cancel),
        )
        .route(
            "/api/local-models/comfyui-dir",
            post(crate::local_models::api_set_comfyui_dir),
        )
        .route(
            "/api/local-models/comfyui/status",
            get(crate::local_models::api_comfyui_status),
        )
        .route(
            "/api/local-models/media/found-workflows",
            get(crate::local_models::api_found_workflows),
        )
        .route(
            "/api/local-models/media/generate",
            post(crate::local_models::api_media_generate),
        )
        .route(
            "/api/local-models/media/status",
            get(crate::local_models::api_media_status),
        )
        .route(
            "/api/local-models/media/jobs",
            get(crate::local_models::api_media_jobs),
        )
        .route(
            "/api/local-models/media/cancel",
            post(crate::local_models::api_media_cancel),
        )
        .route(
            "/api/local-models/media/custom-workflow",
            post(crate::local_models::api_save_custom_workflow),
        )
        .route(
            "/api/local-models/media/custom-workflows",
            get(crate::local_models::api_list_custom_workflows),
        )
        .route(
            "/api/local-models/media/custom-workflow/{name}",
            axum::routing::delete(crate::local_models::api_delete_custom_workflow),
        )
        .route(
            "/api/local-models/workflows/sample",
            get(crate::local_models::api_sample_workflows),
        )
        .route(
            "/api/local-models/cloud-media/providers",
            get(crate::local_models::api_cloud_media_providers),
        )
        .route(
            "/api/local-models/cloud-media/config",
            post(crate::local_models::api_cloud_media_config),
        )
        .route("/v1/browser/page-map", post(dashboard::browser_page_map))
        .with_state(dashboard_state);

    Router::new()
        .route("/health", get(health))
        .route("/mcp", post(mcp_endpoint))
        .route("/rpc", post(rpc_endpoint))
        .route("/v1/info", get(info))
        .route("/v1/adapters", get(adapters))
        .merge(dashboard)
        .layer(middleware::from_fn_with_state(hub, track_activity))
        .layer(RequestBodyLimitLayer::new(8 * 1024 * 1024))
        .layer(CorsLayer::permissive())
        .with_state(state)
        .merge(controls)
        .layer(middleware::from_fn(crate::host_ui::exclude_agents))
}

async fn track_activity(State(hub): State<CompanionHub>, request: Request, next: Next) -> Response {
    let path = request.uri().path().to_string();
    let track = !(path == "/health"
        || path.starts_with("/ui")
        || path == "/v1/status"
        || path == "/v1/events"
        || path.starts_with("/api/companion")
        || path.starts_with("/api/update")
        || path.starts_with("/api/recorder")
        || path.starts_with("/api/approvals")
        || path.starts_with("/api/local-ai")
        || path.starts_with("/api/local-models")
        || path == "/api/shutdown");
    if track {
        hub.begin_request();
    }
    let response = next.run(request).await;
    if track {
        hub.end_request();
    }
    response
}

pub async fn serve(kernel: Kernel, bind: &str) -> crate::error::Result<()> {
    serve_with(kernel, ServeOptions::daemon(bind)).await
}

pub async fn serve_with(kernel: Kernel, opts: ServeOptions) -> crate::error::Result<()> {
    kernel.enable_background_ai_summary();
    let home = kernel.config().home.clone();
    let (hub, mut shutdown_rx) = CompanionHub::new(home.clone(), opts.launch_mini);
    let updater = UpdateHub::new(
        home,
        opts.dashboard_banner || opts.launch_mini || opts.native_focus.is_some(),
    );
    updater.attach_companion(hub.clone());
    updater.set_runtime(tokio::runtime::Handle::current());
    let signin = crate::signin_stream::SignInManager::new();
    let app = router_with_signin(kernel.clone(), hub.clone(), updater.clone(), signin.clone());
    let (listener, addr) = bind_listener(&opts.bind, opts.fallback_ports).await?;
    hub.set_port(addr.port());
    crate::bots::stack::autostart(kernel.config().home.clone());
    crate::agent_guides::refresh_after_update(&kernel.config().home);
    crate::updater::repair_stale_shipped_files_near_exe();
    hub.remote().start(DashboardState {
        kernel: kernel.clone(),
        companion: hub.clone(),
        updater: updater.clone(),
        signin: signin.clone(),
    }).await;
    let discovery = crate::companion::discovery::Discovery::publish(addr, &kernel.config().home);
    hub.refresh_from_kernel(&kernel);
    if let Some(handler) = opts.native_focus.clone() {
        hub.set_native_desktop_focus(handler);
    }
    if let Some(ready) = &opts.ready_tx {
        let _ = ready.send(addr);
    }
    if opts.check_updates {
        updater.spawn_startup_check();
    }
    if !is_loopback(addr.ip()) {
        eprintln!(
            "osminiai warning: bound to {addr}; the dashboard is reachable beyond this computer"
        );
    }
    eprintln!("osminiai serving on http://{addr}  (MCP POST /mcp, JSON-RPC POST /rpc)");
    if opts.dashboard_banner || opts.open_browser {
        let ui = dashboard_url(addr);
        println!("OSminiAI dashboard: {ui}");
        eprintln!("OSminiAI dashboard: {ui}");
        if opts.open_browser {
            open_browser(&ui);
        }
    }
    let mut runtime = match CompanionRuntime::start(hub.clone(), kernel.clone(), opts.launch_mini, updater.clone()) {
        Ok(runtime) => runtime,
        Err(error) => {
            hub.remote().stop().await;
            return Err(error);
        }
    };
    let watchdog = crate::watchdog::start(hub.team().clone());
    let speech=crate::companion::team::voice::watch(hub.clone());
    crate::companion::sessions::start(hub.clone(), kernel.clone());
    let shutdown_hub = hub.clone();
    let idle_timeout_secs = opts.idle_timeout_secs;
    let shutdown_kernel = kernel;
    let shutdown_signin = signin;
    let (draining, drain_started) = tokio::sync::oneshot::channel();
    let shutdown = async move {
        loop {
            if *shutdown_rx.borrow() {
                break;
            }
            tokio::select! {
                changed = shutdown_rx.changed() => {
                    if changed.is_err() || *shutdown_rx.borrow() {
                        break;
                    }
                }
                _ = tokio::signal::ctrl_c() => {
                    shutdown_hub.request_shutdown();
                    break;
                }
                _ = tokio::time::sleep(std::time::Duration::from_secs(1)) => {
                    if let Some(limit) = idle_timeout_secs {
                        let idle_ms = now_ms().saturating_sub(shutdown_hub.last_activity_ms());
                        if shutdown_hub.active_count() == 0 && idle_ms >= limit.saturating_mul(1000) {
                            shutdown_hub.request_shutdown();
                            break;
                        }
                    }
                }
            }
        }
        shutdown_signin.close_all().await;
        shutdown_kernel.processes().stop_all();
        crate::modal_jobs::cancel_all_for_shutdown();
        crate::comfy_launcher::stop_managed_comfyui();
        let _ = draining.send(());
    };
    let server = std::future::IntoFuture::into_future(
        axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>())
            .with_graceful_shutdown(shutdown),
    );
    tokio::pin!(server);
    // Allow the install response to flush without waiting indefinitely for clients.
    let result = tokio::select! {
        result = &mut server => result,
        _ = drain_started => {
            tokio::time::timeout(std::time::Duration::from_secs(2), server)
                .await
                .unwrap_or(Ok(()))
        }
    }
    .map_err(|e| crate::error::OsMiniError::Other(e.to_string()));
    watchdog.abort();
    hub.request_shutdown();
    crate::companion::launch::shutdown(&hub);
    hub.remote().stop().await;
    drop(discovery);
    runtime.stop();
    let _=speech.join();
    result?;
    if updater.should_relaunch() {
        updater::spawn_relaunch(updater.original_args())?;
    }
    Ok(())
}

pub fn ui_bind(host: &str, port: u16) -> crate::error::Result<String> {
    if let Ok(addr) = host.parse::<SocketAddr>() {
        return Ok(addr.to_string());
    }
    if host.eq_ignore_ascii_case("localhost") {
        return Ok(format!("127.0.0.1:{port}"));
    }
    if host.parse::<IpAddr>().is_ok() {
        return Ok(format!("{host}:{port}"));
    }
    if host.contains(':') && !host.starts_with('[') {
        return Ok(format!("[{host}]:{port}"));
    }
    Err(crate::error::OsMiniError::Invalid(format!(
        "invalid bind address: {host}"
    )))
}

async fn bind_listener(
    bind: &str,
    fallback_ports: bool,
) -> crate::error::Result<(tokio::net::TcpListener, SocketAddr)> {
    let addr: SocketAddr = bind
        .parse()
        .map_err(|e| crate::error::OsMiniError::Invalid(format!("invalid bind address: {e}")))?;
    match tokio::net::TcpListener::bind(addr).await {
        Ok(listener) => {
            let local = listener.local_addr()?;
            Ok((listener, local))
        }
        Err(err) if fallback_ports && addr.port() != 0 => {
            let start = addr.port();
            for offset in 1..=100u16 {
                let Some(port) = start.checked_add(offset) else {
                    break;
                };
                let mut candidate = addr;
                candidate.set_port(port);
                if let Ok(listener) = tokio::net::TcpListener::bind(candidate).await {
                    let local = listener.local_addr()?;
                    eprintln!("osminiai: port {start} is busy, using {port} instead");
                    return Ok((listener, local));
                }
            }
            Err(err.into())
        }
        Err(err) => Err(err.into()),
    }
}

fn dashboard_url(addr: SocketAddr) -> String {
    let host = if addr.ip().is_unspecified() {
        IpAddr::from([127, 0, 0, 1])
    } else {
        addr.ip()
    };
    format!("http://{host}:{}/ui", addr.port())
}

fn is_loopback(ip: IpAddr) -> bool {
    ip.is_loopback()
}

fn open_browser(url: &str) {
    let result = {
        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            std::process::Command::new("cmd")
                .args(["/C", "start", "", url])
                .creation_flags(0x0800_0000) // no console window
                .spawn()
        }
        #[cfg(target_os = "macos")]
        {
            std::process::Command::new("open").arg(url).spawn()
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            std::process::Command::new("xdg-open").arg(url).spawn()
        }
        #[cfg(not(any(unix, target_os = "windows")))]
        {
            Err(std::io::Error::new(
                std::io::ErrorKind::Other,
                "opening a browser is not supported on this platform",
            ))
        }
    };
    if let Err(err) = result {
        eprintln!("osminiai: could not open a browser automatically ({err}). Open {url}");
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

async fn health() -> Json<Value> {
    Json(json!({"ok": true, "service": "osminiai"}))
}

async fn info(State(state): State<AppState>) -> Json<Value> {
    Json(json!({
        "name": "osminiai",
        "version": env!("CARGO_PKG_VERSION"),
        "boot_ms": state.kernel.boot_ms(),
        "sessions": state.kernel.list_sessions(),
    }))
}

async fn adapters(State(state): State<AppState>) -> Json<Value> {
    let adapters: Vec<Value> = state.kernel.adapters_list().into_iter().map(|adapter| {
        let message = if adapter.available {
            None
        } else {
            let name = adapter.id.strip_prefix("custom:").unwrap_or(&adapter.id);
            let name = if name == "browser" { "chrome" } else { name };
            crate::tool_detect::unavailable_for(name)
        };
        let mut value = json!(adapter);
        if let Some(message) = message {
            value["message"] = json!(message);
        }
        value
    }).collect();
    Json(json!({
        "adapters": adapters,
        "mounts": state.kernel.mounts_list(),
        "timeouts": state.kernel.adapter_timeouts(),
    }))
}

async fn mcp_endpoint(
    headers: axum::http::HeaderMap,
    peer: Option<axum::Extension<axum::extract::ConnectInfo<SocketAddr>>>,
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    if body["params"]["name"].as_str().is_some_and(|n| n.starts_with("desktop_"))
        && (!peer.is_some_and(|p| p.0.0.ip().is_loopback()) || !dashboard::localhost_request(&headers)
            || headers.contains_key("origin"))
    {
        return (StatusCode::FORBIDDEN, Json(json!({"error":"local MCP client only"})));
    }
    if body["method"] == "tools/call"
        && body["params"]["name"] == "companion_say"
        && !dashboard::localhost_request(&headers)
    {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({"error":"localhost only"})),
        );
    }
    match state.mcp.handle_value(body).await {
        Some(value) => (StatusCode::OK, Json(value)),
        None => (StatusCode::ACCEPTED, Json(json!({}))),
    }
}

async fn rpc_endpoint(
    headers: axum::http::HeaderMap,
    peer: Option<axum::Extension<axum::extract::ConnectInfo<SocketAddr>>>,
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    mcp_endpoint(headers, peer, State(state), Json(body)).await
}
