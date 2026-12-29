//! Agent proposals: an in-app agent can propose a new agent, and only the owner
//! creates it by approving that specific proposal in the dashboard.
use super::*;
use std::sync::OnceLock;

const MAX_WAITING: usize = 6;
const MAX_NAME: usize = 80;
const MAX_DESCRIPTION: usize = 200;
const MAX_INSTRUCTIONS: usize = 8000;
const MAX_AGENTS: usize = 200;

/// Random per-process secret proving a decision came from the owner's dashboard page.
/// It is never written to disk or logs.
fn owner_token() -> &'static str {
    static TOKEN: OnceLock<String> = OnceLock::new();
    TOKEN.get_or_init(|| {
        format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        )
    })
}

/// The Windows desktop app injects the token into its own window instead, so the
/// served page never carries it there.
pub(crate) fn owner_page_token() -> Option<&'static str> {
    std::env::var_os("OSMINIAI_DESKTOP_OWNER")
        .is_none()
        .then(owner_token)
}

/// Called by the desktop binary before it starts its server.
pub fn desktop_owner_setup() -> String {
    std::env::set_var("OSMINIAI_DESKTOP_OWNER", "1");
    format!(
        "window.__osminiaiOwnerToken={};",
        serde_json::to_string(owner_token()).unwrap_or_else(|_| "\"\"".into())
    )
}

#[derive(Serialize, Deserialize, Clone)]
pub(super) struct Proposal {
    id: String,
    proposer_id: String,
    proposer_name: String,
    name: String,
    description: String,
    instructions: String,
    base_url: String,
    model: String,
    api_key_env: String,
    read_workspace_chat: bool,
    read_workspace_files: bool,
    created_ms: u64,
}

impl Proposal {
    /// Everything the owner should see. Never includes the key variable's value.
    fn public(&self) -> Value {
        json!({
            "id": self.id,
            "proposer_id": self.proposer_id,
            "proposer": self.proposer_name,
            "name": self.name,
            "description": self.description,
            "instructions": self.instructions,
            "provider": self.base_url,
            "model": self.model,
            "uses_key_variable": !self.api_key_env.is_empty(),
            "tool_mode": "read-only",
            "read_workspace_chat": self.read_workspace_chat,
            "read_workspace_files": self.read_workspace_files,
            "schedules": "none",
            "created_ms": self.created_ms,
        })
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

fn proposals_path(home: &Dir) -> std::path::PathBuf {
    home.join("agents").join("proposals.json")
}

static PROPOSALS: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

fn load(home: &Dir) -> Result<Vec<Proposal>> {
    match fs::read(proposals_path(home)) {
        Ok(data) => serde_json::from_slice(&data).map_err(io),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(vec![]),
        Err(e) => Err(io(e)),
    }
}

fn save(home: &Dir, rows: &[Proposal]) -> Result<()> {
    let dir = home.join("agents");
    fs::create_dir_all(&dir).map_err(io)?;
    let tmp = tempfile::NamedTempFile::new_in(dir).map_err(io)?;
    serde_json::to_writer(&tmp, rows).map_err(io)?;
    tmp.persist(proposals_path(home)).map_err(io)?;
    Ok(())
}

/// Display text is untrusted: drop control and invisible direction characters.
fn clean_text(s: &str) -> String {
    s.chars()
        .filter(|c| {
            (*c == '\n' || *c == '\t' || !c.is_control())
                && !matches!(*c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}')
        })
        .collect::<String>()
        .trim()
        .to_string()
}

fn same_name(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}

fn provider_label(url: &str) -> &str {
    match url {
        STACK => "Free AI Stack",
        OLLAMA => "Local Ollama",
        other => other,
    }
}

/// Lanes the owner already configured: the model of each existing agent, on that
/// agent's provider. Returns (base_url, model, api_key_env).
fn configured_lanes(rows: &[Record]) -> Vec<(String, String, String)> {
    let mut out: Vec<(String, String, String)> = vec![];
    for r in rows {
        let lane = (
            r.agent.base_url.clone(),
            r.agent.model.clone(),
            r.agent.api_key_env.clone(),
        );
        if !out.contains(&lane) {
            out.push(lane);
        }
    }
    out
}

pub(super) fn lanes_hint(home: &Dir) -> String {
    db(home, false, |rows| {
        let mut names: Vec<String> = configured_lanes(rows)
            .into_iter()
            .map(|l| l.1)
            .collect();
        names.sort();
        names.dedup();
        Ok(names.join(", "))
    })
    .unwrap_or_default()
}

/// Store a proposal from `proposer`. Creates no agent.
pub(super) fn propose(home: &Dir, proposer: &Agent, args: &Value) -> std::result::Result<String, String> {
    let allowed_keys = ["name", "description", "instructions", "model"];
    let obj = args.as_object().ok_or("Send the proposal as an object.")?;
    if let Some(extra) = obj.keys().find(|k| !allowed_keys.contains(&k.as_str())) {
        return Err(format!(
            "Proposal rejected: '{extra}' is not allowed. A proposal can only set name, description, instructions and model. The owner sets access, providers and keys."
        ));
    }
    let field = |k: &str| -> std::result::Result<String, String> {
        match obj.get(k) {
            None | Some(Value::Null) => Ok(String::new()),
            Some(Value::String(s)) => Ok(clean_text(s)),
            Some(_) => Err(format!("Proposal rejected: {k} must be text.")),
        }
    };
    let name = field("name")?;
    let description = field("description")?;
    let instructions = field("instructions")?;
    let model = field("model")?;
    if name.is_empty() || name.chars().count() > MAX_NAME {
        return Err(format!("Proposal rejected: name must be 1–{MAX_NAME} characters."));
    }
    if description.chars().count() > MAX_DESCRIPTION {
        return Err(format!(
            "Proposal rejected: description must be at most {MAX_DESCRIPTION} characters."
        ));
    }
    if instructions.is_empty() || instructions.chars().count() > MAX_INSTRUCTIONS {
        return Err(format!(
            "Proposal rejected: instructions must be 1–{MAX_INSTRUCTIONS} characters."
        ));
    }
    if !safe(&name) || !safe(&description) || !safe(&instructions) {
        return Err("Proposal rejected: the text looks like it contains a secret or credential.".into());
    }
    let _guard = PROPOSALS.lock();
    let result = db(home, false, |rows| {
        if rows.len() >= MAX_AGENTS {
            return Ok(Err("Proposal rejected: too many agents.".to_string()));
        }
        let mut waiting = load(home).map_err(|_| io(()))?;
        if rows.iter().any(|r| same_name(&r.agent.name, &name))
            || waiting.iter().any(|p| same_name(&p.name, &name))
        {
            return Ok(Err(format!(
                "Proposal rejected: an agent or waiting proposal named '{name}' already exists. Pick another name."
            )));
        }
        if waiting.len() >= MAX_WAITING {
            return Ok(Err(format!(
                "Proposal rejected: {MAX_WAITING} proposals are already waiting for the owner. Ask the owner to approve or deny those first."
            )));
        }
        let lanes = configured_lanes(rows);
        let lane = if model.is_empty() || model == proposer.model {
            (
                proposer.base_url.clone(),
                proposer.model.clone(),
                proposer.api_key_env.clone(),
            )
        } else {
            let matches: Vec<_> = lanes.iter().filter(|l| l.1 == model).cloned().collect();
            let same_provider: Vec<_> = matches
                .iter()
                .filter(|l| l.0 == proposer.base_url)
                .cloned()
                .collect();
            if same_provider.len() == 1 {
                same_provider[0].clone()
            } else if matches.len() == 1 {
                matches[0].clone()
            } else if matches.is_empty() {
                let names: Vec<_> = lanes.iter().map(|l| l.1.clone()).collect();
                return Ok(Err(format!(
                    "Proposal rejected: model lane '{model}' is not configured. Use one of: {}.",
                    names.join(", ")
                )));
            } else {
                return Ok(Err(format!(
                    "Proposal rejected: model lane '{model}' is ambiguous. Leave model empty to use your own lane."
                )));
            }
        };
        let proposal = Proposal {
            id: uuid::Uuid::new_v4().to_string(),
            proposer_id: proposer.id.clone(),
            proposer_name: proposer.name.clone(),
            name: name.clone(),
            description,
            instructions,
            base_url: lane.0.clone(),
            model: lane.1.clone(),
            api_key_env: lane.2,
            read_workspace_chat: proposer.read_workspace_chat,
            read_workspace_files: proposer.read_workspace_files,
            created_ms: now_ms(),
        };
        let id = proposal.id.clone();
        waiting.push(proposal);
        save(home, &waiting).map_err(|_| io(()))?;
        Ok(Ok(format!(
            "Proposal {id} for agent '{name}' (lane {}, {}) is waiting for the owner's approval in the Agents tab. NOT CREATED YET: no agent exists until the owner approves this proposal. You cannot approve it yourself.",
            lane.1,
            provider_label(&lane.0)
        )))
    });
    match result {
        Ok(r) => r,
        Err(_) => Err("Proposal failed: could not read or save agent data.".into()),
    }
}

/// Outcome of earlier proposals, so the proposing agent can report truthfully.
pub(super) fn outcomes(home: &Dir, proposer_id: &str) -> Vec<String> {
    let path = home.join("agents").join("proposal-outcomes.json");
    let rows: Vec<Value> = fs::read(path)
        .ok()
        .and_then(|d| serde_json::from_slice(&d).ok())
        .unwrap_or_default();
    rows.iter()
        .filter(|r| r["proposer_id"] == proposer_id)
        .rev()
        .take(6)
        .map(|r| {
            format!(
                "Proposal for '{}': {}",
                r["name"].as_str().unwrap_or(""),
                r["outcome"].as_str().unwrap_or("")
            )
        })
        .collect()
}

fn record_outcome(home: &Dir, p: &Proposal, outcome: &str) {
    let path = home.join("agents").join("proposal-outcomes.json");
    let mut rows: Vec<Value> = fs::read(&path)
        .ok()
        .and_then(|d| serde_json::from_slice(&d).ok())
        .unwrap_or_default();
    rows.push(json!({"proposer_id":p.proposer_id,"name":p.name,"outcome":outcome,"ms":now_ms()}));
    let skip = rows.len().saturating_sub(50);
    rows.drain(..skip);
    if let Some(dir) = path.parent().map(|d| d.to_path_buf()) {
        if let Ok(tmp) = tempfile::NamedTempFile::new_in(dir) {
            if serde_json::to_writer(&tmp, &rows).is_ok() {
                let _ = tmp.persist(path);
            }
        }
    }
}

pub(super) async fn list_proposals(State(s): State<DashboardState>) -> Result<Json<Value>> {
    let home = &s.kernel.config().home;
    let _guard = PROPOSALS.lock();
    let rows = load(home)?;
    Ok(Json(json!({"proposals": rows.iter().map(Proposal::public).collect::<Vec<_>>()})))
}

#[derive(Deserialize)]
pub(super) struct ProposalDecision {
    proposal_id: String,
    approve: bool,
}

fn owner_request(h: &axum::http::HeaderMap, peer: Option<std::net::SocketAddr>) -> bool {
    use subtle::ConstantTimeEq;
    let host_ok = crate::dashboard::localhost_request(h);
    let peer_ok = peer.is_none_or(|p| p.ip().is_loopback());
    let origin_ok = h.get("origin").is_some_and(|v| {
        v.to_str().ok() == Some(format!("http://{}", h["host"].to_str().unwrap_or_default()).as_str())
    });
    let fetch_ok = h
        .get("sec-fetch-site")
        .is_none_or(|v| v == "same-origin");
    let agent = h.contains_key("x-osminiai-agent")
        || h.get_all("user-agent")
            .iter()
            .any(|v| v.to_str().unwrap_or_default().contains("OSminiAI-Agent"));
    let token_ok = h
        .get("x-osminiai-owner")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| bool::from(v.as_bytes().ct_eq(owner_token().as_bytes())));
    host_ok && peer_ok && origin_ok && fetch_ok && !agent && token_ok
}

pub(super) async fn decide_proposal(
    State(s): State<DashboardState>,
    peer: Option<axum::Extension<axum::extract::ConnectInfo<std::net::SocketAddr>>>,
    headers: axum::http::HeaderMap,
    Json(q): Json<ProposalDecision>,
) -> Result<Json<Value>> {
    if !owner_request(&headers, peer.map(|p| p.0 .0)) {
        return Err(error(
            StatusCode::FORBIDDEN,
            "Only the owner can approve or deny an agent proposal, from the OSminiAI dashboard.",
        ));
    }
    let home = s.kernel.config().home.clone();
    let _guard = PROPOSALS.lock();
    let mut waiting = load(&home)?;
    let Some(index) = waiting.iter().position(|p| p.id == q.proposal_id) else {
        return Err(error(
            StatusCode::CONFLICT,
            "This proposal is no longer waiting. Reload the Agents tab.",
        ));
    };
    let p = waiting[index].clone();
    if !q.approve {
        waiting.remove(index);
        save(&home, &waiting)?;
        record_outcome(&home, &p, "denied by the owner; no agent was created");
        return Ok(Json(json!({"ok":true,"created":null,"denied":p.name})));
    }
    let created = db(&home, true, |rows| {
        if rows.iter().any(|r| same_name(&r.agent.name, &p.name)) {
            return Err(error(
                StatusCode::CONFLICT,
                "An agent with this name already exists. Deny this proposal.",
            ));
        }
        // The lane must still be configured the same way as when it was proposed.
        if !configured_lanes(rows)
            .iter()
            .any(|l| l.0 == p.base_url && l.1 == p.model && l.2 == p.api_key_env)
        {
            return Err(error(
                StatusCode::CONFLICT,
                "The proposed model lane is no longer configured. Deny this proposal.",
            ));
        }
        let agent = Agent {
            tool_mode: "read-only".into(),
            name: p.name.clone(),
            description: p.description.clone(),
            system_prompt: p.instructions.clone(),
            base_url: p.base_url.clone(),
            model: p.model.clone(),
            api_key_env: p.api_key_env.clone(),
            read_workspace_chat: p.read_workspace_chat,
            read_workspace_files: p.read_workspace_files,
            ..Agent::default()
        };
        agent.validate()?;
        let r = record(agent);
        let out = r.agent.clone();
        rows.push(r);
        Ok(out)
    })?;
    waiting.remove(index);
    save(&home, &waiting)?;
    record_outcome(
        &home,
        &p,
        &format!("approved by the owner; agent '{}' was created (read-only)", created.name),
    );
    Ok(Json(json!({"ok":true,"created":created})))
}

/// Drop proposals from a deleted agent.
pub(super) fn forget_proposer(home: &Dir, proposer_id: &str) {
    let _guard = PROPOSALS.lock();
    if let Ok(mut rows) = load(home) {
        let before = rows.len();
        rows.retain(|p| p.proposer_id != proposer_id);
        if rows.len() != before {
            let _ = save(home, &rows);
        }
    }
}
