//! On-demand Modal cloud GPU jobs.
//!
//! A job runs only after the owner clicks Approve in the app. It runs as a Modal
//! *ephemeral* app (`modal run`), which exists only while that one command runs and has no
//! public web address, so nothing outside this computer can wake the GPU. When the command
//! ends (success, error, cancel, time limit, app closing) the local process is killed and
//! OSminiAI checks that no container of that job is left, stopping any that are.
//!
//! Health checks, model lists and router status never call Modal from here.

use crate::dashboard::DashboardState;
use axum::{
    extract::{Path as AxPath, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
    Json, Router,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    fs,
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Mutex, OnceLock},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

type Error = (StatusCode, Json<Value>);
fn err(code: StatusCode, msg: impl Into<String>) -> Error {
    (code, Json(json!({"error": msg.into()})))
}

/// L40S list price used only for the estimate shown before a job. Modal bills per second.
/// modal.com/pricing lists the L40S at $0.000553 per second, about $1.99 per hour.
const L40S_USD_PER_SECOND: f64 = 0.000553;
const L40S_USD_PER_HOUR: f64 = L40S_USD_PER_SECOND * 3600.0;
const DEFAULT_MONTHLY_LIMIT_USD: f64 = 20.0;
const DEFAULT_MONTHLY_CREDIT_USD: f64 = 30.0;
const APPROVAL_TTL: Duration = Duration::from_secs(10 * 60);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Chat,
    #[serde(rename = "3d")]
    ThreeD,
}

impl Kind {
    fn app_name(self) -> &'static str {
        match self {
            Kind::Chat => "osminiai-job-chat",
            Kind::ThreeD => "osminiai-job-3d",
        }
    }
    fn script(self) -> &'static str {
        match self {
            Kind::Chat => "modal_llm_job.py",
            Kind::ThreeD => "modal_3d_pixal3d.py",
        }
    }
    fn label(self) -> &'static str {
        match self {
            Kind::Chat => "Big-model chat on a rented cloud GPU (gpt-oss-20b)",
            Kind::ThreeD => "Picture to 3D model on a rented cloud GPU (Pixal3D in ComfyUI)",
        }
    }
    /// Estimated minutes of GPU time, including the cold start.
    fn estimate_minutes(self) -> f64 {
        match self {
            Kind::Chat => 6.0,
            Kind::ThreeD => 12.0,
        }
    }
    fn time_limit(self) -> Duration {
        if let Some(secs) = std::env::var("OSMINIAI_MODAL_JOB_LIMIT_SECS").ok().and_then(|v| v.parse::<u64>().ok()) {
            return Duration::from_secs(secs.max(1));
        }
        match self {
            Kind::Chat => Duration::from_secs(15 * 60),
            Kind::ThreeD => Duration::from_secs(20 * 60),
        }
    }
    fn parse(s: &str) -> Option<Kind> {
        match s {
            "chat" => Some(Kind::Chat),
            "3d" => Some(Kind::ThreeD),
            _ => None,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Settings {
    #[serde(default = "default_limit")]
    monthly_limit_usd: f64,
    #[serde(default = "default_credit")]
    monthly_credit_usd: f64,
}
fn default_limit() -> f64 {
    DEFAULT_MONTHLY_LIMIT_USD
}
fn default_credit() -> f64 {
    DEFAULT_MONTHLY_CREDIT_USD
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            monthly_limit_usd: DEFAULT_MONTHLY_LIMIT_USD,
            monthly_credit_usd: DEFAULT_MONTHLY_CREDIT_USD,
        }
    }
}

#[derive(Clone, Serialize)]
struct JobView {
    id: String,
    kind: Kind,
    status: String,
    message: String,
    started_unix: u64,
    elapsed_seconds: f64,
    time_limit_seconds: u64,
    result_path: Option<String>,
    result_text: Option<String>,
    estimated_cost_usd: f64,
    actual_cost_usd: Option<f64>,
    containers_left: Option<usize>,
    cleanup_note: String,
}

struct Job {
    view: JobView,
    cancel: bool,
    done: bool,
}

struct Pending {
    kind: Kind,
    created: Instant,
    payload: Value,
    estimate: f64,
    metered_usd: f64,
}

#[derive(Default)]
struct Registry {
    jobs: HashMap<String, Job>,
    pending: HashMap<String, Pending>,
    startup_checked: bool,
    startup_report: Value,
}

fn registry() -> &'static Mutex<Registry> {
    static R: OnceLock<Mutex<Registry>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(Registry::default()))
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn new_id() -> String {
    let mut b = [0u8; 8];
    let _ = getrandom::fill(&mut b);
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn jobs_dir(home: &Path) -> PathBuf {
    home.join("modal-jobs")
}

fn settings(home: &Path) -> Settings {
    fs::read_to_string(jobs_dir(home).join("settings.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

/// Folder that holds the Modal job scripts.
fn scripts_dir(home: &Path) -> Option<PathBuf> {
    let mut candidates = vec![];
    if let Some(d) = std::env::var_os("OSMINIAI_MODAL_JOBS_DIR") {
        candidates.push(PathBuf::from(d));
    }
    candidates.push(home.join("free-ai-stack").join("modal"));
    if let Ok(exe) = std::env::current_exe() {
        if let Some(p) = exe.parent() {
            candidates.push(p.join("free-ai-stack").join("modal"));
        }
    }
    candidates.push(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("free-ai-stack").join("modal"));
    candidates
        .into_iter()
        .find(|d| d.join("modal_llm_job.py").is_file() && d.join("modal_3d_pixal3d.py").is_file())
}

/// The Modal command. Tests point OSMINIAI_MODAL_CLI at a fake.
fn modal_cli(home: &Path) -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("OSMINIAI_MODAL_CLI") {
        return Some(PathBuf::from(p));
    }
    let mut roots = vec![home.join("free-ai-stack")];
    if let Some(d) = std::env::var_os("OSMINIAI_FREE_STACK_DIR") {
        roots.push(PathBuf::from(d));
    }
    if cfg!(windows) {
        roots.push(PathBuf::from(r"C:\AI\osminiai-free-stack"));
    }
    for r in roots {
        let p = if cfg!(windows) {
            r.join(".venv").join("Scripts").join("modal.exe")
        } else {
            r.join(".venv").join("bin").join("modal")
        };
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

struct CliOut {
    ok: bool,
    text: String,
}

fn run_cli(cli: &Path, args: &[&str], timeout: Duration) -> CliOut {
    let mut cmd = Command::new(cli);
    cmd.args(args)
        .env("PYTHONIOENCODING", "utf-8")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            return CliOut {
                ok: false,
                text: format!("could not start the Modal command: {e}"),
            }
        }
    };
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let mut text = String::new();
                if let Some(mut o) = child.stdout.take() {
                    let _ = o.read_to_string(&mut text);
                }
                if let Some(mut e) = child.stderr.take() {
                    let _ = e.read_to_string(&mut text);
                }
                return CliOut {
                    ok: status.success(),
                    text,
                };
            }
            Ok(None) => {
                if start.elapsed() > timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    return CliOut {
                        ok: false,
                        text: "the Modal command took too long".into(),
                    };
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(e) => {
                return CliOut {
                    ok: false,
                    text: format!("Modal command error: {e}"),
                }
            }
        }
    }
}

fn parse_json_loose(text: &str) -> Option<Value> {
    if let Ok(v) = serde_json::from_str::<Value>(text.trim()) {
        return Some(v);
    }
    let start = text.find(['[', '{'])?;
    let end = text.rfind([']', '}'])?;
    serde_json::from_str(&text[start..=end]).ok()
}

fn num(v: &Value) -> Option<f64> {
    v.as_f64().or_else(|| v.as_str().and_then(|s| s.parse().ok()))
}

#[derive(Debug, Clone, Serialize)]
struct Billing {
    metered_usd: f64,
    credits_used_usd: f64,
    billed_usd: f64,
}

fn read_billing(cli: &Path) -> Result<Billing, String> {
    let out = run_cli(cli, &["billing", "summary", "--for", "this month", "--json"], Duration::from_secs(60));
    if !out.ok {
        return Err("Modal did not return this month's billing.".into());
    }
    let v = parse_json_loose(&out.text).ok_or("Modal billing answer could not be read.")?;
    let metered = num(&v["metered_cost"]).ok_or("Modal billing answer had no metered cost.")?;
    let credits = v["adjustments"]["credits"].as_f64().or_else(|| num(&v["adjustments"]["credits"])).unwrap_or(0.0).abs();
    let billed = num(&v["billed_cost"]).unwrap_or(0.0);
    Ok(Billing {
        metered_usd: metered,
        credits_used_usd: credits,
        billed_usd: billed,
    })
}

fn list_containers(cli: &Path) -> Result<Vec<Value>, String> {
    let out = run_cli(cli, &["container", "list", "--json"], Duration::from_secs(60));
    if !out.ok {
        return Err("Could not list Modal containers.".into());
    }
    match parse_json_loose(&out.text) {
        Some(Value::Array(a)) => Ok(a),
        _ => Err("Modal container list could not be read.".into()),
    }
}

fn job_containers(all: &[Value], app_name: &str) -> Vec<String> {
    all.iter()
        .filter(|c| c["app_name"].as_str() == Some(app_name))
        .filter_map(|c| c["container_id"].as_str().map(str::to_owned))
        .collect()
}

/// Stop leftover containers of our job apps and confirm none remain.
fn stop_and_verify(cli: &Path, app_name: &str) -> (Option<usize>, String) {
    let all = match list_containers(cli) {
        Ok(a) => a,
        Err(e) => return (None, format!("{e} Check the Modal dashboard.")),
    };
    let ids = job_containers(&all, app_name);
    if ids.is_empty() {
        return (Some(0), "Checked: no cloud GPU is left running for this job.".into());
    }
    for id in &ids {
        let _ = run_cli(cli, &["container", "stop", id], Duration::from_secs(60));
    }
    std::thread::sleep(Duration::from_millis(500));
    match list_containers(cli) {
        Ok(after) => {
            let left = job_containers(&after, app_name).len();
            if left == 0 {
                (Some(0), format!("Stopped {} leftover container(s). Checked: none left.", ids.len()))
            } else {
                (Some(left), format!("{left} container(s) still running. Stop them in the Modal dashboard."))
            }
        }
        Err(e) => (None, format!("{e} Check the Modal dashboard.")),
    }
}

fn deployed_old_apps(cli: &Path) -> Vec<String> {
    let out = run_cli(cli, &["app", "list", "--json"], Duration::from_secs(60));
    let Some(Value::Array(apps)) = parse_json_loose(&out.text) else {
        return vec![];
    };
    apps.iter()
        .filter(|a| a["state"].as_str() == Some("deployed"))
        .filter_map(|a| a["description"].as_str().map(str::to_owned))
        .filter(|n| n == "free-stack-llm-burst" || n == "free-stack-trellis2")
        .collect()
}

fn startup_check(home: &Path) -> Value {
    let Some(cli) = modal_cli(home) else {
        return json!({"checked": false, "message": "Modal command not found, so leftovers were not checked."});
    };
    let mut stopped = vec![];
    let mut left = 0usize;
    for kind in [Kind::Chat, Kind::ThreeD] {
        if let Ok(all) = list_containers(&cli) {
            if !job_containers(&all, kind.app_name()).is_empty() {
                let (n, _) = stop_and_verify(&cli, kind.app_name());
                stopped.push(kind.app_name());
                left += n.unwrap_or(1);
            }
        }
    }
    let old = deployed_old_apps(&cli);
    json!({
        "checked": true,
        "stopped_leftover_jobs": stopped,
        "leftovers_still_running": left,
        "old_always_on_apps_still_deployed": old,
        "message": if old.is_empty() {
            "No old always-on Modal addresses are deployed."
        } else {
            "Old always-on Modal apps are still deployed. They have a public address that outside checks can wake. Ask before stopping them."
        }
    })
}

/// Only sexual content involving minors is refused. Private and 18+ jobs are allowed
/// after the owner sees a warning and approves. There is no other content filter.
fn minor_sexual_reason(payload: &Value) -> Option<&'static str> {
    if payload["minor_sexual"].as_bool() == Some(true) {
        return Some("Sexual content involving minors is not allowed, so this job will not start.");
    }
    None
}

fn same_origin_owner(headers: &HeaderMap) -> bool {
    // Browsers send Origin on POST. Require it to match this app, like the approvals API.
    let host = headers.get("host").and_then(|v| v.to_str().ok()).unwrap_or_default();
    match headers.get("origin").and_then(|v| v.to_str().ok()) {
        Some(origin) => origin == format!("http://{host}"),
        None => false,
    }
}

pub fn routes() -> Router<DashboardState> {
    Router::new()
        .route("/api/modal-jobs/status", get(status))
        .route("/api/modal-jobs/preview", post(preview))
        .route("/api/modal-jobs/start", post(start))
        .route("/api/modal-jobs/{id}/cancel", post(cancel))
        .route("/api/modal-jobs/settings", post(save_settings))
}

async fn status(State(s): State<DashboardState>) -> Json<Value> {
    let home = s.kernel.config().home.clone();
    let report = tokio::task::spawn_blocking(move || {
        let need = {
            let r = registry().lock().unwrap();
            !r.startup_checked
        };
        if need {
            let rep = startup_check(&home);
            let mut r = registry().lock().unwrap();
            r.startup_checked = true;
            r.startup_report = rep;
        }
        let r = registry().lock().unwrap();
        let mut jobs: Vec<JobView> = r.jobs.values().map(|j| j.view.clone()).collect();
        jobs.sort_by_key(|j| j.started_unix);
        let set = settings(&home);
        json!({
            "jobs": jobs,
            "startup_check": r.startup_report,
            "monthly_limit_usd": set.monthly_limit_usd,
            "monthly_credit_usd": set.monthly_credit_usd,
            "modal_cli_found": modal_cli(&home).is_some(),
            "scripts_found": scripts_dir(&home).is_some(),
            "how_it_works": "Cloud GPUs stay off. A job starts only after you click Approve, runs once, and is shut down and checked afterwards."
        })
    })
    .await
    .unwrap_or_else(|_| json!({"error": "status failed"}));
    Json(report)
}

#[derive(Deserialize)]
struct PreviewReq {
    kind: String,
    #[serde(default)]
    prompt: String,
    #[serde(default)]
    image_base64: String,
    #[serde(default)]
    private: bool,
    #[serde(default)]
    adult: bool,
    #[serde(default)]
    minor_sexual: bool,
    #[serde(default)]
    max_tokens: Option<u32>,
}

async fn preview(State(s): State<DashboardState>, Json(q): Json<PreviewReq>) -> Result<Json<Value>, Error> {
    let Some(kind) = Kind::parse(&q.kind) else {
        return Err(err(StatusCode::BAD_REQUEST, "Choose chat or 3d."));
    };
    let payload = json!({
        "prompt": q.prompt,
        "image_base64": q.image_base64,
        "private": q.private,
        "adult": q.adult,
        "minor_sexual": q.minor_sexual,
        "max_tokens": q.max_tokens.unwrap_or(512),
    });
    if let Some(reason) = minor_sexual_reason(&payload) {
        return Err(err(StatusCode::FORBIDDEN, reason));
    }
    match kind {
        Kind::Chat if q.prompt.trim().is_empty() => {
            return Err(err(StatusCode::BAD_REQUEST, "Type the message for the chat job."));
        }
        Kind::ThreeD if q.image_base64.trim().is_empty() => {
            return Err(err(StatusCode::BAD_REQUEST, "Choose a picture for the 3D job."));
        }
        _ => {}
    }
    let home = s.kernel.config().home.clone();
    let result = tokio::task::spawn_blocking(move || {
        let cli = modal_cli(&home).ok_or("The Modal command was not found, so the job cannot start.")?;
        if scripts_dir(&home).is_none() {
            return Err("The Modal job files were not found, so the job cannot start.");
        }
        let billing = read_billing(&cli).map_err(|e| {
            // leak the string into a static message
            let _ = e;
            "Could not read this month's Modal spending, so the job will not start. Try again when billing can be read."
        })?;
        let set = settings(&home);
        let estimate = kind.estimate_minutes() / 60.0 * L40S_USD_PER_HOUR;
        if spend_blocks(billing.metered_usd, estimate, set.monthly_limit_usd) {
            return Err("This month's Modal spending plus this job would pass the monthly limit, so the job will not start.");
        }
        let running = {
            let r = registry().lock().unwrap();
            r.jobs.values().any(|j| !j.done)
        };
        if running {
            return Err("Another cloud GPU job is still running. Wait for it to finish or cancel it.");
        }
        let id = new_id();
        registry().lock().unwrap().pending.insert(
            id.clone(),
            Pending {
                kind,
                created: Instant::now(),
                payload,
                estimate,
                metered_usd: billing.metered_usd,
            },
        );
        let credit_left = (set.monthly_credit_usd - billing.credits_used_usd).max(0.0);
        Ok(json!({
            "approval_id": id,
            "kind": kind,
            "what_will_run": kind.label(),
            "where": "Modal's cloud, on one L40S GPU, only for this job",
            "estimated_minutes": kind.estimate_minutes(),
            "estimated_cost_usd": (estimate * 100.0).round() / 100.0,
            "time_limit_minutes": kind.time_limit().as_secs() / 60,
            "month_to_date_metered_usd": billing.metered_usd,
            "month_to_date_billed_usd": billing.billed_usd,
            "credit_left_estimate_usd": (credit_left * 100.0).round() / 100.0,
            "credit_note": "Credit left is the monthly credit setting minus the credits Modal says were used this month.",
            "monthly_limit_usd": set.monthly_limit_usd,
            "privacy": if q.private || q.adult {
                "Warning: this job and its files leave this PC and go to Modal. Modal's rules apply, and this could limit or ban the account."
            } else {
                "This job and its files go to Modal's cloud."
            },
            "private_or_adult_warning": q.private || q.adult,
            "needs_click": "Nothing starts until you click Approve."
        }))
    })
    .await
    .map_err(|_| err(StatusCode::INTERNAL_SERVER_ERROR, "Preview failed."))?;
    match result {
        Ok(v) => Ok(Json(v)),
        Err(m) => Err(err(StatusCode::CONFLICT, m)),
    }
}

#[derive(Deserialize)]
struct StartReq {
    approval_id: String,
    #[serde(default)]
    approved: bool,
}

async fn start(
    State(s): State<DashboardState>,
    headers: HeaderMap,
    Json(q): Json<StartReq>,
) -> Result<Json<Value>, Error> {
    if !same_origin_owner(&headers) {
        return Err(err(
            StatusCode::FORBIDDEN,
            "Only the Approve button in the OSminiAI window can start a cloud GPU job.",
        ));
    }
    if !q.approved {
        return Err(err(StatusCode::FORBIDDEN, "The job was not approved, so nothing started."));
    }
    let pending = {
        let mut r = registry().lock().unwrap();
        r.pending.remove(&q.approval_id)
    };
    let Some(p) = pending else {
        return Err(err(StatusCode::FORBIDDEN, "No matching approval. Preview the job and click Approve."));
    };
    if p.created.elapsed() > APPROVAL_TTL {
        return Err(err(StatusCode::FORBIDDEN, "That approval expired. Preview the job again."));
    }
    let home = s.kernel.config().home.clone();
    launch_pending(home, p)
}

/// Starts an approved job. `run_job` re-reads Modal billing and re-applies the monthly
/// limit before anything runs, so every approval path ends in the same spend guard.
fn launch_pending(home: PathBuf, p: Pending) -> Result<Json<Value>, Error> {
    if let Some(reason) = minor_sexual_reason(&p.payload) {
        return Err(err(StatusCode::FORBIDDEN, reason));
    }
    let id = new_id();
    let view = JobView {
        id: id.clone(),
        kind: p.kind,
        status: "starting".into(),
        message: "Starting the cloud GPU for this job.".into(),
        started_unix: now_unix(),
        elapsed_seconds: 0.0,
        time_limit_seconds: p.kind.time_limit().as_secs(),
        result_path: None,
        result_text: None,
        estimated_cost_usd: (p.estimate * 100.0).round() / 100.0,
        actual_cost_usd: None,
        containers_left: None,
        cleanup_note: String::new(),
    };
    {
        let mut r = registry().lock().unwrap();
        if r.jobs.values().any(|j| !j.done) {
            return Err(err(StatusCode::CONFLICT, "Another cloud GPU job is still running."));
        }
        r.jobs.insert(
            id.clone(),
            Job {
                view: view.clone(),
                cancel: false,
                done: false,
            },
        );
    }
    let job_id = id.clone();
    std::thread::spawn(move || run_job(home, job_id, p));
    Ok(Json(json!({"job": view})))
}

/// True when this job would push the month past the owner's spending limit.
/// Fails closed on non-finite, negative, or zero-limit inputs.
fn spend_blocks(metered_usd: f64, estimate_usd: f64, limit_usd: f64) -> bool {
    !metered_usd.is_finite()
        || !estimate_usd.is_finite()
        || !limit_usd.is_finite()
        || metered_usd < 0.0
        || estimate_usd < 0.0
        || limit_usd <= 0.0
        || metered_usd + estimate_usd > limit_usd
}

/// Paid cloud GPU jobs that are waiting for the owner, shaped for the paired phone.
pub(crate) fn phone_pending(home: &Path) -> Vec<Value> {
    let set = settings(home);
    let r = registry().lock().unwrap();
    let mut rows: Vec<(Instant, Value)> = r
        .pending
        .iter()
        .filter(|(_, p)| p.created.elapsed() <= APPROVAL_TTL)
        .map(|(id, p)| {
            (
                p.created,
                json!({
                    "id": id,
                    "source": "modal",
                    "kind": "cloud_gpu_job",
                    "summary": p.kind.label(),
                    "paid": true,
                    "estimated_cost_usd": (p.estimate * 100.0).round() / 100.0,
                    "monthly_limit_usd": set.monthly_limit_usd,
                    "over_limit": spend_blocks(p.metered_usd, p.estimate, set.monthly_limit_usd),
                    "expires_in_secs": APPROVAL_TTL.saturating_sub(p.created.elapsed()).as_secs(),
                    "warning": "This job costs real money on your Modal account and its files leave this PC. The monthly spending limit is checked again before it starts.",
                }),
            )
        })
        .collect();
    rows.sort_by_key(|(created, _)| *created);
    rows.into_iter().map(|(_, v)| v).collect()
}

pub(crate) fn phone_has_pending(id: &str) -> bool {
    registry().lock().unwrap().pending.contains_key(id)
}

/// Owner decision from the paired phone. Approving keeps every spend check: the limit is
/// compared with preview metered spend plus estimate, live billing is re-read before
/// starting, and `run_job` compares live billing again right before spawning `modal run`.
pub(crate) fn phone_decide(
    home: &Path,
    id: &str,
    approve: bool,
) -> std::result::Result<Value, (StatusCode, String)> {
    let pending = registry().lock().unwrap().pending.remove(id);
    let Some(p) = pending else {
        return Err((StatusCode::NOT_FOUND, "No matching paid approval.".into()));
    };
    if !approve {
        return Ok(json!({"ok": true, "state": "denied"}));
    }
    if p.created.elapsed() > APPROVAL_TTL {
        return Err((StatusCode::GONE, "That approval expired. Preview the job again.".into()));
    }
    if let Some(reason) = minor_sexual_reason(&p.payload) {
        return Err((StatusCode::FORBIDDEN, reason.into()));
    }
    let set = settings(home);
    if spend_blocks(p.metered_usd, p.estimate, set.monthly_limit_usd) {
        return Err((
            StatusCode::CONFLICT,
            "This month's Modal spending plus this job would pass the monthly spending limit, so it will not start.".into(),
        ));
    }
    let cli = modal_cli(home).ok_or_else(|| {
        (
            StatusCode::CONFLICT,
            "The Modal command was not found, so this paid job cannot verify billing or start.".into(),
        )
    })?;
    let billing = read_billing(&cli).map_err(|_| {
        (
            StatusCode::CONFLICT,
            "Could not read this month's Modal spending, so the job will not start.".into(),
        )
    })?;
    if spend_blocks(billing.metered_usd, p.estimate, set.monthly_limit_usd) {
        return Err((
            StatusCode::CONFLICT,
            "This month's Modal spending plus this job would pass the monthly spending limit, so it will not start.".into(),
        ));
    }
    match launch_pending(home.to_path_buf(), p) {
        Ok(Json(v)) => Ok(json!({"ok": true, "state": "approved", "job": v["job"]})),
        Err((code, Json(v))) => Err((
            code,
            v["error"].as_str().unwrap_or("Could not start the job.").to_string(),
        )),
    }
}

#[cfg(test)]
pub(crate) fn test_add_pending(id: &str, estimate: f64) {
    test_add_pending_with_metered(id, estimate, 0.0);
}

#[cfg(test)]
pub(crate) fn test_add_pending_with_metered(id: &str, estimate: f64, metered_usd: f64) {
    registry().lock().unwrap().pending.insert(
        id.to_string(),
        Pending {
            kind: Kind::Chat,
            created: Instant::now(),
            payload: json!({"prompt": "test"}),
            estimate,
            metered_usd,
        },
    );
}

#[cfg(test)]
pub(crate) fn test_set_limit(home: &Path, limit: f64) {
    let dir = jobs_dir(home);
    fs::create_dir_all(&dir).unwrap();
    let set = Settings {
        monthly_limit_usd: limit,
        monthly_credit_usd: 0.0,
    };
    fs::write(dir.join("settings.json"), serde_json::to_string(&set).unwrap()).unwrap();
}

#[cfg(test)]
mod phone_spend_tests {
    use super::*;

    #[test]
    fn spend_guard_blocks_over_limit_only() {
        assert!(spend_blocks(19.5, 1.0, 20.0));
        assert!(!spend_blocks(10.0, 1.0, 20.0));
        assert!(!spend_blocks(19.0, 1.0, 20.0));
        // Fails closed on NaN, infinity, negative values, or a zero spending limit.
        assert!(spend_blocks(f64::NAN, 1.0, 20.0));
        assert!(spend_blocks(0.0, f64::NAN, 20.0));
        assert!(spend_blocks(0.0, 1.0, f64::NAN));
        assert!(spend_blocks(f64::INFINITY, 0.0, 20.0));
        assert!(spend_blocks(-1.0, 1.0, 20.0));
        assert!(spend_blocks(0.0, -1.0, 20.0));
        assert!(spend_blocks(0.0, 0.1, 0.0));
        assert!(spend_blocks(0.0, 0.1, -5.0));
    }

    #[test]
    fn phone_denial_removes_pending_and_over_limit_never_starts() {
        let dir = tempfile::tempdir().unwrap();
        test_set_limit(dir.path(), 0.5);
        test_add_pending("phone-test-deny", 2.0);
        test_add_pending("phone-test-over", 2.0);
        let rows = phone_pending(dir.path());
        let row = rows.iter().find(|r| r["id"] == "phone-test-over").unwrap();
        assert_eq!(row["paid"], true);
        assert_eq!(row["over_limit"], true);
        let denied = phone_decide(dir.path(), "phone-test-deny", false).unwrap();
        assert_eq!(denied["state"], "denied");
        assert!(!phone_has_pending("phone-test-deny"));
        let (code, _) = phone_decide(dir.path(), "phone-test-over", true).unwrap_err();
        assert_eq!(code, StatusCode::CONFLICT);
        assert!(!phone_has_pending("phone-test-over"));
        let (code, _) = phone_decide(dir.path(), "phone-test-over", true).unwrap_err();
        assert_eq!(code, StatusCode::NOT_FOUND);
    }

    #[test]
    fn phone_spend_guard_enforces_cumulative_spend_and_missing_billing() {
        let dir = tempfile::tempdir().unwrap();
        test_set_limit(dir.path(), 20.0);
        // Estimate alone ($1) is under $20, but metered ($19.50) + $1 exceeds $20.
        test_add_pending_with_metered("phone-test-cumul", 1.0, 19.5);
        let rows = phone_pending(dir.path());
        let row = rows.iter().find(|r| r["id"] == "phone-test-cumul").unwrap();
        assert_eq!(row["over_limit"], true);
        let (code, _) = phone_decide(dir.path(), "phone-test-cumul", true).unwrap_err();
        assert_eq!(code, StatusCode::CONFLICT);
        assert!(!phone_has_pending("phone-test-cumul"));
        // Even under-limit jobs fail closed when Modal billing cannot be verified.
        test_add_pending_with_metered("phone-test-nocli", 0.1, 0.0);
        let (code, _) = phone_decide(dir.path(), "phone-test-nocli", true).unwrap_err();
        assert_eq!(code, StatusCode::CONFLICT);
        assert!(!phone_has_pending("phone-test-nocli"));
    }
}

fn update(id: &str, f: impl FnOnce(&mut Job)) {
    if let Some(j) = registry().lock().unwrap().jobs.get_mut(id) {
        f(j);
    }
}

fn cancelled(id: &str) -> bool {
    registry()
        .lock()
        .unwrap()
        .jobs
        .get(id)
        .map(|j| j.cancel)
        .unwrap_or(true)
}

fn kill_tree(child: &mut std::process::Child) {
    #[cfg(windows)]
    {
        let _ = Command::new("taskkill")
            .args(["/PID", &child.id().to_string(), "/T", "/F"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn run_job(home: PathBuf, id: String, p: Pending) {
    let started = Instant::now();
    let dir = jobs_dir(&home).join(&id);
    let _ = fs::create_dir_all(&dir);
    let cli = modal_cli(&home);
    let scripts = scripts_dir(&home);
    let before = cli.as_ref().and_then(|c| read_billing(c).ok());

    let mut outcome = "failed".to_string();
    let mut message = String::new();
    let mut result_path = None;
    let mut result_text = None;

    let prepared = (|| -> Result<(PathBuf, PathBuf, Vec<String>), String> {
        let cli = cli.clone().ok_or("The Modal command was not found.")?;
        let scripts = scripts.clone().ok_or("The Modal job files were not found.")?;
        // Re-check the limit right before starting.
        let billing = read_billing(&cli).map_err(|_| {
            "Could not read this month's Modal spending, so the job did not start.".to_string()
        })?;
        let set = settings(&home);
        if spend_blocks(billing.metered_usd, p.estimate, set.monthly_limit_usd) {
            return Err("The monthly Modal limit is reached, so the job did not start.".into());
        }
        let script = scripts.join(p.kind.script());
        let mut args = vec!["run".to_string(), script.to_string_lossy().into_owned()];
        match p.kind {
            Kind::Chat => {
                let req = dir.join("request.json");
                let body = json!({
                    "messages": [{"role": "user", "content": p.payload["prompt"].as_str().unwrap_or("")}],
                    "max_tokens": p.payload["max_tokens"].as_u64().unwrap_or(512),
                });
                fs::write(&req, body.to_string()).map_err(|e| e.to_string())?;
                let out = dir.join("reply.json");
                args.extend(["--request".into(), req.to_string_lossy().into_owned(), "--out".into(), out.to_string_lossy().into_owned()]);
            }
            Kind::ThreeD => {
                let raw = p.payload["image_base64"].as_str().unwrap_or("");
                let raw = raw.split_once(",").filter(|(h, _)| h.starts_with("data:")).map(|(_, b)| b).unwrap_or(raw);
                let bytes = b64_decode(raw).ok_or("The picture could not be read.")?;
                let img = dir.join("input.png");
                fs::write(&img, bytes).map_err(|e| e.to_string())?;
                let out = dir.join("model.glb");
                args.extend(["--image".into(), img.to_string_lossy().into_owned(), "--out".into(), out.to_string_lossy().into_owned()]);
            }
        }
        Ok((cli, script, args))
    })();

    match prepared {
        Err(e) => {
            message = e;
        }
        Ok((cli, _script, args)) => {
            let log = fs::File::create(dir.join("modal.log")).ok();
            let mut cmd = Command::new(&cli);
            cmd.args(&args)
                .current_dir(scripts.clone().unwrap_or_else(|| dir.clone()))
                .env("PYTHONIOENCODING", "utf-8")
                .stdin(Stdio::null());
            if let Some(f) = log {
                let f2 = f.try_clone().ok();
                cmd.stdout(Stdio::from(f));
                if let Some(f2) = f2 {
                    cmd.stderr(Stdio::from(f2));
                }
            }
            update(&id, |j| {
                j.view.status = "running".into();
                j.view.message = "The cloud GPU is working on this job.".into();
            });
            match cmd.spawn() {
                Err(e) => message = format!("Could not start the Modal command: {e}"),
                Ok(mut child) => {
                    let limit = p.kind.time_limit();
                    loop {
                        match child.try_wait() {
                            Ok(Some(st)) => {
                                if st.success() {
                                    outcome = "finished".into();
                                } else {
                                    outcome = "failed".into();
                                    message = "The cloud job failed. See modal.log in the job folder.".into();
                                }
                                break;
                            }
                            Ok(None) => {
                                if cancelled(&id) {
                                    kill_tree(&mut child);
                                    outcome = "cancelled".into();
                                    message = "You cancelled the job.".into();
                                    break;
                                }
                                if started.elapsed() > limit {
                                    kill_tree(&mut child);
                                    outcome = "timed_out".into();
                                    message = "The job passed its time limit and was stopped.".into();
                                    break;
                                }
                                std::thread::sleep(Duration::from_millis(300));
                            }
                            Err(e) => {
                                kill_tree(&mut child);
                                message = format!("Lost track of the Modal command: {e}");
                                break;
                            }
                        }
                        update(&id, |j| j.view.elapsed_seconds = started.elapsed().as_secs_f64());
                    }
                }
            }
            if outcome == "finished" {
                match p.kind {
                    Kind::Chat => {
                        let out = dir.join("reply.json");
                        match fs::read_to_string(&out) {
                            Ok(t) => {
                                let v: Value = serde_json::from_str(&t).unwrap_or(json!({}));
                                result_text = v["reply"].as_str().map(str::to_owned).or(Some(t));
                                result_path = Some(out.to_string_lossy().into_owned());
                                message = "The reply was saved.".into();
                            }
                            Err(_) => {
                                outcome = "failed".into();
                                message = "The job ended but no reply was saved.".into();
                            }
                        }
                    }
                    Kind::ThreeD => {
                        let out = dir.join("model.glb");
                        let ok = fs::read(&out).map(|b| b.starts_with(b"glTF")).unwrap_or(false);
                        if ok {
                            let dest_dir = workspace_dir(&home);
                            let _ = fs::create_dir_all(&dest_dir);
                            let dest = dest_dir.join(format!("modal-3d-{id}.glb"));
                            if fs::copy(&out, &dest).is_ok() {
                                result_path = Some(dest.to_string_lossy().into_owned());
                            } else {
                                result_path = Some(out.to_string_lossy().into_owned());
                            }
                            message = "The 3D model was saved in the OSminiAI workspace.".into();
                        } else {
                            outcome = "failed".into();
                            message = "The job ended but no 3D model was saved.".into();
                        }
                    }
                }
            }
        }
    }

    // Always clean up, on every exit path.
    let (left, note) = match cli.as_ref() {
        Some(c) => stop_and_verify(c, p.kind.app_name()),
        None => (None, "Modal command not found; nothing was started.".into()),
    };
    let after = cli.as_ref().and_then(|c| read_billing(c).ok());
    let actual = match (before, after) {
        (Some(b), Some(a)) => Some(((a.metered_usd - b.metered_usd).max(0.0) * 10000.0).round() / 10000.0),
        _ => None,
    };
    let elapsed = started.elapsed().as_secs_f64();
    update(&id, |j| {
        j.done = true;
        j.view.status = outcome.clone();
        j.view.message = message.clone();
        j.view.elapsed_seconds = elapsed;
        j.view.result_path = result_path.clone();
        j.view.result_text = result_text.clone();
        j.view.actual_cost_usd = actual;
        j.view.containers_left = left;
        j.view.cleanup_note = note.clone();
    });
    let _ = fs::write(
        dir.join("job.json"),
        serde_json::to_string_pretty(&registry().lock().unwrap().jobs.get(&id).map(|j| j.view.clone())).unwrap_or_default(),
    );
}

fn workspace_dir(home: &Path) -> PathBuf {
    // Default session workspace used by OSminiAI.
    let a = home.join("sessions").join("default").join("workspace");
    if a.is_dir() {
        return a.join("modal-3d");
    }
    home.join("workspace").join("modal-3d")
}

fn b64_decode(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut buf = 0u32;
    let mut bits = 0;
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' | b'\n' | b'\r' | b' ' => continue,
            _ => return None,
        } as u32;
        buf = (buf << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
        }
    }
    Some(out)
}

async fn cancel(State(_s): State<DashboardState>, AxPath(id): AxPath<String>, headers: HeaderMap) -> Result<Json<Value>, Error> {
    if !same_origin_owner(&headers) {
        return Err(err(StatusCode::FORBIDDEN, "Only the OSminiAI window can cancel a job."));
    }
    let mut r = registry().lock().unwrap();
    match r.jobs.get_mut(&id) {
        Some(j) if !j.done => {
            j.cancel = true;
            Ok(Json(json!({"cancelling": true})))
        }
        Some(_) => Ok(Json(json!({"cancelling": false, "message": "That job already ended."}))),
        None => Err(err(StatusCode::NOT_FOUND, "No such job.")),
    }
}

async fn save_settings(State(s): State<DashboardState>, headers: HeaderMap, Json(v): Json<Value>) -> Result<Json<Value>, Error> {
    if !same_origin_owner(&headers) {
        return Err(err(StatusCode::FORBIDDEN, "Only the OSminiAI window can change this."));
    }
    let home = s.kernel.config().home.clone();
    let mut set = settings(&home);
    if let Some(x) = v["monthly_limit_usd"].as_f64() {
        if !(0.0..=1000.0).contains(&x) {
            return Err(err(StatusCode::BAD_REQUEST, "Monthly limit must be between 0 and 1000."));
        }
        set.monthly_limit_usd = x;
    }
    let dir = jobs_dir(&home);
    let _ = fs::create_dir_all(&dir);
    fs::write(dir.join("settings.json"), serde_json::to_string_pretty(&set).unwrap()).map_err(|_| err(StatusCode::INTERNAL_SERVER_ERROR, "Could not save."))?;
    Ok(Json(json!(set)))
}

/// Called when the app is closing: cancel running jobs so their cleanup runs.
pub fn cancel_all_for_shutdown() {
    let mut r = registry().lock().unwrap();
    for j in r.jobs.values_mut() {
        if !j.done {
            j.cancel = true;
        }
    }
}
