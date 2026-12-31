use super::{context::*, providers::*, *};
use crate::dashboard::DashboardState;
use axum::{
    extract::{Path as Id, State},
    http::StatusCode,
    routing::{get, post},
    Json, Router,
};
pub fn routes() -> Router<DashboardState> {
    Router::new()
        .route("/api/agent/providers", get(providers))
        .route("/api/agent/providers/settings", post(settings))
        .route("/api/agent/providers/{id}", post(edit))
        .route("/api/agent/run", post(run))
        .route("/api/agent/runs", get(list))
        .route("/api/agent/runs/{id}", get(show))
        .route("/api/agent/runs/{id}/cancel", post(cancel))
        .route("/api/agent/runs/{id}/resume", post(resume))
}
struct Error;
impl From<OsMiniError> for Error {
    fn from(_: OsMiniError) -> Self {
        Error
    }
}
impl axum::response::IntoResponse for Error {
    fn into_response(self) -> axum::response::Response {
        (
            StatusCode::BAD_REQUEST,
            "Invalid agent request or storage error",
        )
            .into_response()
    }
}
type Reply = std::result::Result<Json<Value>, Error>;
async fn providers(State(d): State<DashboardState>) -> Reply {
    public_settings(&d.kernel.config().home).await
}
async fn public_settings(home: &Path) -> Reply {
    let mut data = Settings::read(home)?.public().await;
    let mut health: std::collections::BTreeMap<String, Health> =
        load(&home.join("agent_provider_health.json"))?;
    for p in data["providers"].as_array_mut().ok_or(Error)? {
        if let Some(h) = health.get_mut(p["id"].as_str().ok_or(Error)?) {
            h.refresh();
            p["health"] = json!(h);
        }
    }
    Ok(Json(data))
}
async fn settings(State(d): State<DashboardState>, Json(v): Json<Value>) -> Reply {
    let home = &d.kernel.config().home;
    let mut cfg = Settings::read(home)?;
    cfg.allow_paid = v["allow_paid"].as_bool().ok_or(Error)?;
    save(&home.join("agent_providers.json"), &cfg)?;
    Ok(Json(json!({"allow_paid":cfg.allow_paid})))
}
async fn edit(State(d): State<DashboardState>, Id(id): Id<String>, Json(v): Json<Value>) -> Reply {
    if !defaults().iter().any(|p| p.id == id) {
        return Err(Error);
    }
    let home = &d.kernel.config().home;
    let mut cfg = Settings::read(home)?;
    let entry = cfg.providers.entry(id).or_insert(json!({}));
    if v.get("base_url").is_some() && v["base_url"] != entry["base_url"] {
        entry["api_key"] = Value::Null
    }
    for field in ["api_key", "account_id", "base_url", "model", "enabled"] {
        if let Some(x) = v.get(field) {
            if !x.is_null()
                && !(if field == "enabled" {
                    x.is_boolean()
                } else {
                    x.is_string()
                })
            {
                return Err(Error);
            }
            entry[field] = x.clone()
        }
    }
    save(&home.join("agent_providers.json"), &cfg)?;
    public_settings(home).await
}
fn start(k: Kernel, s: AgentTaskState) -> Reply {
    let result = json!({"run_id":s.run_id,"state":s});
    tokio::spawn(async move {
        let _ = execute(Arc::new(k), s, None, None).await;
    });
    Ok(Json(result))
}
async fn run(State(d): State<DashboardState>, Json(mut c): Json<RunConfig>) -> Reply {
    c.out_dir = None; // Only the CLI may choose a host output directory.
    let s = prepare(&d.kernel.config().home, &c)?;
    start(d.kernel, s)
}
async fn list(State(d): State<DashboardState>) -> Reply {
    Ok(Json(json!(AgentTaskState::list(&d.kernel.config().home)?)))
}
async fn show(State(d): State<DashboardState>, Id(id): Id<String>) -> Reply {
    Ok(Json(json!(AgentTaskState::load(
        &d.kernel.config().home,
        &id
    )?)))
}
async fn cancel(State(d): State<DashboardState>, Id(id): Id<String>) -> Reply {
    let home = &d.kernel.config().home;
    let mut s = AgentTaskState::load(home, &id)?;
    if s.status == Status::Running {
        fs::write(cancel_path(home, &id), []).map_err(|_| Error)?;
        s.status = Status::Cancelled;
        s.save(home)?
    }
    Ok(Json(json!(s)))
}
async fn resume(State(d): State<DashboardState>, Id(id): Id<String>) -> Reply {
    let s = AgentTaskState::load(&d.kernel.config().home, &id)?;
    start(d.kernel, s)
}
