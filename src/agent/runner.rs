use super::{context::*, providers::*, *};
use std::collections::BTreeMap;
pub type ProviderTransport =
    Arc<dyn Fn(&Provider, &Value) -> (u16, Option<u64>, Value) + Send + Sync>;
#[derive(Deserialize)]
#[serde(default)]
pub struct RunConfig {
    #[serde(default)]
    pub out_dir: Option<String>,
    pub goal: String,
    pub allow_paid: bool,
    pub max_steps: u32,
    pub max_calls_per_provider: Option<u32>,
    pub min_context_tokens: usize,
    #[serde(skip)]
    pub transport: Option<ProviderTransport>,
    #[serde(skip)]
    pub providers: Option<Vec<Provider>>,
}
impl Default for RunConfig {
    fn default() -> Self {
        Self {
            out_dir: None,
            goal: String::new(),
            allow_paid: false,
            max_steps: 20,
            max_calls_per_provider: None,
            min_context_tokens: 0,
            providers: None,
            transport: None,
        }
    }
}
pub(super) fn prepare(home: &Path, c: &RunConfig) -> Result<AgentTaskState> {
    if c.goal.trim().is_empty() {
        return Err(OsMiniError::Invalid("Missing goal".into()));
    }
    let mut s = AgentTaskState::new(c.goal.clone());
    s.out_dir = c.out_dir.clone();
    s.allow_paid = c.allow_paid || Settings::read(home)?.allow_paid;
    s.max_steps = c.max_steps;
    s.max_calls_per_provider = c.max_calls_per_provider;
    s.min_context_tokens = c.min_context_tokens;
    s.save(home)?;
    Ok(s)
}
pub async fn run_agent_job(k: Arc<Kernel>, c: RunConfig) -> Result<AgentTaskState> {
    let mut s = prepare(&k.config().home, &c)?;
    s.progress = true;
    execute(k, s, c.providers, c.transport).await
}
pub async fn resume_agent_job(k: Arc<Kernel>, id: &str) -> Result<AgentTaskState> {
    let mut s = AgentTaskState::load(&k.config().home, id)?;
    s.progress = true;
    execute(k, s, None, None).await
}
pub(super) fn cancel_path(home: &Path, id: &str) -> std::path::PathBuf {
    home.join("agent_runs").join(format!("{id}.cancel"))
}
pub(super) async fn execute(
    k: Arc<Kernel>,
    mut s: AgentTaskState,
    custom: Option<Vec<Provider>>,
    transport: Option<ProviderTransport>,
) -> Result<AgentTaskState> {
    let home = &k.config().home;
    let lock = fs::File::create(home.join("agent_runs").join(format!("{}.lock", s.run_id)))?;
    lock.try_lock()
        .map_err(|_| OsMiniError::Conflict("Already running".into()))?;
    if s.status == Status::Completed {
        return Ok(s);
    }
    let cancel = cancel_path(home, &s.run_id);
    if s.status == Status::Cancelled && cancel.exists() {
        fs::remove_file(&cancel)?
    }
    s.status = Status::Running;
    s.error = None;
    s.save(home)?;
    let result = drive(&k, &mut s, custom, transport).await;
    if cancel.exists() {
        s.status = Status::Cancelled
    } else if let Err(e) = result {
        s.status = Status::Failed;
        s.error = Some(e.to_string())
    }
    s.updated_at_ms = now();
    s.save(home)?;
    Ok(s)
}
const TOOLS: [(&str, &str); 20] = [
    ("vfs_list", "path"),
    ("vfs_read", "path"),
    ("vfs_write", "path content"),
    ("vfs_glob", "pattern"),
    ("vfs_search", "pattern query"),
    ("snapshot_create", "name"),
    ("snapshot_list", ""),
    ("memory_put", "namespace key value"),
    ("memory_get", "namespace key"),
    ("skill_list", ""),
    ("vfs_delete", "path"),
    ("snapshot_rollback", "id"),
    ("skill_run", "name vars"),
    ("adapters_list", ""),
    ("adapter_run", "adapter action args"),
    ("osminiai_exec", "program args timeout_ms"),
    ("memory_search", "namespace query tag"),
    ("activity_post", "message"),
    ("team_post", "message"),
    ("finish", "answer"),
];
fn schemas() -> Vec<Value> {
    TOOLS.iter().map(|(name,args)|{
        let mut props=json!({});
        for key in args.split_whitespace(){
            props[key]=match key {
                "args" if *name=="osminiai_exec"=>json!({"type":"array","items":{"type":"string"}}),
                "args"|"vars"=>json!({"type":"object"}),
                "timeout_ms"=>json!({"type":"integer"}),
                _=>json!({"type":"string"})
            };
        }
        json!({"type":"function","function":{"name":name,"parameters":{"type":"object","properties":props}}})
    }).collect()
}

pub fn export_workspace(k: &Kernel, session: &str, dest_dir: &Path) -> Result<Vec<String>> {
    let mut exported = Vec::new();
    for path in k.vfs_glob(session, "**/*")? {
        let stat = k.vfs_stat(session, &path)?;
        if !stat.is_file && !stat.is_dir {
            return Err(OsMiniError::Invalid(format!(
                "Cannot export link or special file {path}"
            )));
        }
        if stat.is_dir {
            continue;
        }
        let (tmp, dest) = stage_output(dest_dir, &path, &k.vfs_read(session, &path)?)?;
        tmp.persist(dest).map_err(|e| e.error)?;
        exported.push(path);
    }
    Ok(exported)
}

fn stage_output(
    root: &Path,
    path: &str,
    content: &[u8],
) -> Result<(tempfile::NamedTempFile, std::path::PathBuf)> {
    use std::io::Write;
    let invalid =
        || OsMiniError::Invalid("Expected a relative file path without traversal or links".into());
    if path.contains(['\\', ':']) || path.split('/').any(|x| matches!(x, "" | ".." | ".")) {
        return Err(invalid());
    }
    if root
        .components()
        .any(|c| c == std::path::Component::ParentDir)
    {
        return Err(invalid());
    }
    for dir in root
        .ancestors()
        .filter(|p| !p.as_os_str().is_empty())
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
    {
        if !dir.try_exists()? {
            fs::create_dir(dir)?;
        }
        if !fs::symlink_metadata(dir)?.is_dir() {
            return Err(invalid());
        }
    }
    let mut dir = fs::canonicalize(root)?;
    let mut parts = path.rsplitn(2, '/');
    let file = parts.next().ok_or_else(invalid)?;
    if let Some(parent) = parts.next() {
        for part in parent.split('/') {
            dir.push(part);
            match fs::create_dir(&dir) {
                Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => return Err(e.into()),
                _ => {}
            }
            if !fs::symlink_metadata(&dir)?.is_dir() {
                return Err(invalid());
            }
        }
    }
    let dest = dir.join(file);
    if fs::symlink_metadata(&dest).is_ok_and(|m| !m.is_file()) {
        return Err(invalid());
    }
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(content)?;
    Ok((tmp, dest))
}
async fn tool(k: &Kernel, s: &mut AgentTaskState, name: &str, a: &Value) -> Result<Value> {
    let id = k.default_session();
    let arg = |key: &str| {
        a[key]
            .as_str()
            .ok_or_else(|| OsMiniError::Invalid(key.into()))
    };
    let ns = a["namespace"].as_str().unwrap_or("agent");
    Ok(match name {
        "vfs_list" => json!(k.vfs_list(id, a["path"].as_str().unwrap_or(""))?),
        "vfs_read" => json!(String::from_utf8_lossy(&k.vfs_read(id, arg("path")?)?)),
        "vfs_glob" => json!(k.vfs_glob(id, arg("pattern")?)?),
        "vfs_search" => json!(k.vfs_search(
            id,
            a["pattern"].as_str().unwrap_or("**/*"),
            a["query"].as_str()
        )?),
        "vfs_write" => {
            let path = arg("path")?;
            let content = arg("content")?;
            if !s.snapshot_taken {
                let snap = k.snapshot_create(id, Some(&format!("agent-{}", s.run_id)))?;
                s.snapshot_taken = true;
                s.event(format!("Created undo snapshot {}", json!(snap)));
                s.save(&k.config().home)?
            }
            k.vfs_write(id, path, content.as_bytes())?;
            if !s.files_touched.iter().any(|x| x == path) {
                s.files_touched.push(path.into())
            }
            json!({"written":path})
        }
        "vfs_delete" => {
            k.vfs_delete(id, arg("path")?)?;
            json!({"deleted":a["path"]})
        }
        "snapshot_rollback" => json!(k.snapshot_rollback(id, arg("id")?)?),
        "adapters_list" => json!(k.adapters_list()),
        "adapter_run" => {
            let adapter = arg("adapter")?;
            let action = arg("action")?;
            let prefix = if adapter == "browser" {
                "headless_browser"
            } else {
                adapter
            };
            let tool = k
                .adapters_list()
                .into_iter()
                .filter(|info| info.id == adapter)
                .flat_map(|info| info.tools)
                .find(|t| t == action || t == &format!("{prefix}_{action}"))
                .ok_or_else(|| OsMiniError::Invalid("Unknown adapter action".into()))?;
            json!(
                k.adapter_run(id, &tool, a.get("args").cloned().unwrap_or(json!({})))
                    .await?
            )
        }
        "osminiai_exec" => {
            let args: Vec<String> =
                serde_json::from_value(a.get("args").cloned().unwrap_or(json!([])))?;
            json!(
                k.native_run(id, arg("program")?, &args, a["timeout_ms"].as_u64())
                    .await?
            )
        }
        "skill_run" => {
            let vars = crate::skills::vars_from_json(a.get("vars").unwrap_or(&json!({})))?;
            json!(k.skills_run(id, arg("name")?, vars, false).await?)
        }
        "memory_search" => json!(k.memory_search(
            id,
            a["namespace"].as_str(),
            a["query"].as_str(),
            a["tag"].as_str()
        )?),
        "activity_post" => json!(k.record(
            "agent_note",
            Some(id),
            arg("message")?,
            json!({"run_id":s.run_id})
        )),
        "team_post" => {
            match crate::companion::team::agent_post(&k.config().home, arg("message")?).await? {
                Some(v) => v,
                None => json!(k.record(
                    "agent_note",
                    Some(id),
                    "Team isn't paired yet. Message was not sent.",
                    json!({"run_id":s.run_id})
                )),
            }
        }
        "snapshot_create" => json!(k.snapshot_create(id, a["name"].as_str())?),
        "snapshot_list" => json!(k.snapshot_list(id)?),
        "skill_list" => json!(crate::skills::list_skills(&k.config().home)?),
        "memory_put" => {
            json!(k.memory_set(id, ns, arg("key")?, a["value"].clone(), vec![], None)?)
        }
        "memory_get" => json!(k.memory_get(id, ns, arg("key")?)?),
        "finish" => {
            s.final_answer = Some(arg("answer")?.into());
            s.status = Status::Completed;
            json!("done")
        }
        _ => return Err(OsMiniError::Invalid("Unknown tool".into())),
    })
}
fn parse(text: &str) -> Value {
    let t = text.trim();
    let inner = t
        .strip_prefix("```")
        .and_then(|x| x.strip_suffix("```"))
        .map(str::trim)
        .unwrap_or(t);
    let raw = if inner
        .get(..4)
        .is_some_and(|x| x.eq_ignore_ascii_case("json"))
    {
        &inner[4..]
    } else {
        inner
    };
    serde_json::from_str(raw.trim()).unwrap_or_default()
}
async fn act(k: &Kernel, s: &mut AgentTaskState, msg: &Value) -> Result<()> {
    let text = msg["content"].as_str().unwrap_or_default();
    let obj = parse(text);
    if let Some(plan) = obj["plan"].as_array() {
        s.plan = plan
            .iter()
            .filter_map(Value::as_str)
            .map(|x| PlanStep {
                description: x.into(),
                done: false,
            })
            .collect()
    }
    if let Some(d) = obj["decision"].as_str() {
        s.decisions.push(d.into())
    }
    let mut calls = vec![];
    if let Some(items) = msg["tool_calls"].as_array().filter(|a| !a.is_empty()) {
        for item in items {
            let f = &item["function"];
            calls.push((
                f["name"].as_str().unwrap_or(""),
                f["arguments"]
                    .as_str()
                    .map(parse)
                    .unwrap_or_else(|| f["arguments"].clone()),
            ))
        }
    } else if let Some(name) = obj["action"].as_str().or(obj["tool"].as_str()) {
        calls.push((
            name,
            obj.get("arguments")
                .or_else(|| {
                    (!matches!(name, "osminiai_exec" | "adapter_run"))
                        .then(|| obj.get("args"))
                        .flatten()
                })
                .unwrap_or(&obj)
                .clone(),
        ))
    }
    if calls.is_empty() {
        s.turns.push(ChatMessage::new(
            "user",
            "Execute the next action now. Use finish with answer when complete.",
        ))
    }
    for (name, args) in calls {
        if cancel_path(&k.config().home, &s.run_id).exists() {
            break;
        }
        let action = match name {
            "vfs_write" => "Writing file",
            "vfs_read" => "Reading file",
            "vfs_list" => "Listing files",
            "vfs_search" | "vfs_glob" => "Searching files",
            "snapshot_create" => "Creating snapshot",
            "snapshot_list" => "Listing snapshots",
            "memory_get" => "Reading memory",
            "memory_put" => "Saving memory",
            "skill_list" => "Listing skills",
            "finish" => "Finishing the job",
            _ => "Running tool",
        };
        let target = args["path"].as_str().unwrap_or_default();
        s.event(format!("{action} {target} ({name})"));
        let output = tool(k, s, name, &args).await;
        k.record("agent_tool",Some(k.default_session()),format!("Agent tool: {name}"),json!({"run_id":s.run_id,"tool":name,"ok":output.is_ok(),"provider":s.current_provider}));
        if let Err(err) = &output {
            s.event(format!("{name} failed: {err}"));
        }
        if output.is_ok() {
            if let Some(step) = s.plan.iter_mut().find(|x| !x.done) {
                step.done = true
            }
        }
        let status = if output.is_ok() {
            "Completed"
        } else {
            "Failed"
        };
        let verify = if output.is_ok() && name == "vfs_write" {
            " Verify the file before considering another write."
        } else {
            ""
        };
        let result = output
            .map(|v| v.to_string())
            .unwrap_or_else(|e| format!("Error: {e}"));
        s.turns.push(ChatMessage::new(
            "user",
            format!("{status} {name} {target}.{verify} Result: {result}"),
        ));
        s.last_tool_results.push(ToolResultRecord {
            tool: name.into(),
            result,
        });
        if s.last_tool_results.len() > 5 {
            s.last_tool_results.remove(0);
        }
        s.save(&k.config().home)?;
        if s.status == Status::Completed {
            break;
        }
    }
    Ok(())
}
async fn request(
    client: &reqwest::Client,
    p: &Provider,
    body: &Value,
) -> reqwest::Result<(u16, Option<u64>, Value)> {
    let base = p.base_url.replace("{account_id}", &p.account_id);
    let mut req = client
        .post(format!("{}/chat/completions", base.trim_end_matches('/')))
        .json(body);
    if !p.key.is_empty() {
        req = req.bearer_auth(&p.key)
    }
    let resp = req.send().await?;
    let code = resp.status().as_u16();
    let retry = resp
        .headers()
        .get("retry-after")
        .and_then(|x| x.to_str().ok()?.parse().ok());
    let bytes = resp.bytes().await?;
    Ok((
        code,
        retry,
        serde_json::from_slice(&bytes).unwrap_or_default(),
    ))
}
type Stats = BTreeMap<String, Health>;
static HEALTH_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
fn update(path: &Path, id: &str, f: impl FnOnce(&mut Health)) -> Result<()> {
    let _guard = HEALTH_LOCK.lock().unwrap();
    let mut stats: Stats = load(path)?;
    let h = stats.entry(id.into()).or_default();
    h.refresh();
    f(h);
    save(path, &stats)
}
async fn drive(
    k: &Kernel,
    s: &mut AgentTaskState,
    custom: Option<Vec<Provider>>,
    transport: Option<ProviderTransport>,
) -> Result<()> {
    let home = &k.config().home;
    let path = home.join("agent_provider_health.json");
    let ps = match custom {
        Some(ps) => ps,
        None => Settings::read(home)?.resolve().await,
    };
    if s.progress {
        if let Some(tip) = key_tip(&ps) {
            eprintln!("{tip}");
        }
    }
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(90))
        .build()
        .map_err(|_| OsMiniError::Message("HTTP client unavailable".into()))?;
    let mut calls = vec![0u32; ps.len()];
    let mut blocked = vec![false; ps.len()];
    let mut reason = "reached its limit".to_string();
    let limit = s.step_count.saturating_add(s.max_steps);
    let mut empty_retry = None;
    let mut summarized = false;
    while s.step_count < limit && s.status == Status::Running {
        if cancel_path(home, &s.run_id).exists() {
            return Ok(());
        }
        let mut stats: Stats = load(&path)?;
        let min = s
            .min_context_tokens
            .max(size(&build_handoff_packet(s, 0, 0, 0)) + 128);
        let (i, p) = ps
            .iter()
            .enumerate()
            .find(|(i, p)| {
                !blocked[*i]
                    && !s.max_calls_per_provider.is_some_and(|cap| calls[*i] >= cap)
                    && p.select(
                        stats.entry(p.id.clone()).or_default(),
                        TaskKind::Plan,
                        min,
                        s.allow_paid,
                        s.explicit_content_needed,
                    )
                    .is_some()
            })
            .ok_or_else(|| {
                OsMiniError::Message(format!("No eligible providers remaining ({reason})"))
            })?;
        if let Some(old) = s.current_provider.clone().filter(|x| *x != p.id) {
            let from = ps.iter().find(|q| q.id == old).map_or(&old, |q| &q.name);
            let message = format!(
                "Switched from {from} to {} ({from} {reason}), context carried over.",
                p.name
            );
            k.record(
                "agent_switch",
                Some(k.default_session()),
                &message,
                json!({"run_id":s.run_id}),
            );
            s.switches.push(SwitchEvent {
                from: old,
                to: p.id.clone(),
                at_ms: now(),
                message: message.clone(),
            });
            s.event(message);
            s.pending_check = true;
        }
        s.current_provider = Some(p.id.clone());
        let expected = s
            .plan
            .iter()
            .find(|x| !x.done)
            .map(|x| x.description.clone());
        let compact_window = p.context_window.min(2_000);
        let window = if s.pending_check {
            compact_window
        } else {
            p.context_window
        };
        let retrying = empty_retry == Some(i);
        let reserve = if p.context_window <= 4_000 {
            2048
        } else {
            let limit = if retrying { 8192 } else { 4096 };
            limit.min(p.context_window / 2)
        };
        // Compact checks limit input independently of the reasoning budget.
        let input_reserve = if s.pending_check { window / 8 } else { reserve };
        let mut messages = build_handoff_packet(s, window, 12, input_reserve);
        let kind = if s.pending_check {
            TaskKind::Fast
        } else if !summarized && (needs_resummarize(&messages, window) || s.turns.len() > 12) {
            TaskKind::Summarize
        } else if s.step_count == 0 {
            TaskKind::Plan
        } else {
            TaskKind::Code
        };
        if kind == TaskKind::Fast {
            messages.push(ChatMessage::new("user","Restate the goal and next step as JSON {\"goal\":\"...\",\"next\":\"...\"}. Do not act."))
        }
        if kind == TaskKind::Summarize {
            messages.push(ChatMessage::new(
                "user",
                "Summarize progress, decisions and remaining work. Do not act.",
            ))
        }
        let correction = match kind {
            TaskKind::Fast => "Reply with only one JSON object containing nonempty goal and next strings. Identify the next unfinished action. Do not act.",
            TaskKind::Summarize => "Return a nonempty text summary of completed work and the next unfinished action. Do not act.",
            _ => "Use native tool_calls or one JSON object with action and arguments. No prose or tool markers. Continue with the next unfinished action. Do not repeat completed work. If done, return finish with an answer.",
        };
        if retrying {
            messages.push(ChatMessage::new(
                "user",
                format!("Previous reply was empty or invalid. {correction}"),
            ));
        }
        let model = p
            .select(
                stats.entry(p.id.clone()).or_default(),
                kind,
                min,
                s.allow_paid,
                s.explicit_content_needed,
            )
            .unwrap();
        let stage = match kind {
            TaskKind::Fast => "Checking the goal after switching models".into(),
            TaskKind::Summarize => "Summarizing progress".into(),
            _ => format!("Step {}", s.step_count + 1),
        };
        s.event(format!("{stage} with {} ({model})", p.name));
        s.current_model = Some(model.clone());
        s.updated_at_ms = now();
        s.save(home)?;
        let mut body = json!({"model":model,"messages":messages,"max_tokens":reserve});
        if matches!(kind, TaskKind::Plan | TaskKind::Code) && p.context_window > 4_000 {
            body["tools"] = json!(schemas())
        }
        let (code, retry, v) = loop {
            calls[i] += 1;
            update(&path, &p.id, |h| h.requests += 1)?;
            let response = match &transport {
                Some(send) => Ok(send(p, &body)),
                None => request(&client, p, &body).await,
            };
            let result = response.unwrap_or((0, None, Value::Null));
            // Only normal steps carry schemas. The compact retry cannot retry again.
            if result.0 != 413
                || body.get("tools").is_none()
                || p.daily_request_limit
                    .is_some_and(|limit| stats[&p.id].requests + 1 >= limit)
                || s.max_calls_per_provider.is_some_and(|cap| calls[i] >= cap)
            {
                break result;
            }
            if cancel_path(home, &s.run_id).exists() {
                return Ok(());
            }
            s.event(format!(
                "{} returned HTTP 413. Retrying with compact context.",
                p.name
            ));
            messages = build_handoff_packet(s, compact_window, 12, compact_window / 8);
            if retrying {
                messages.push(ChatMessage::new("user", correction));
            }
            body = json!({"model":model,"messages":messages,"max_tokens":reserve});
        };
        let refused = is_refusal_response(code, &v);
        let msg = &v["choices"][0]["message"];
        let text = msg["content"].as_str().unwrap_or_default().trim();
        let obj = parse(text);
        let known = |v: &Value| TOOLS.iter().any(|(name, _)| v.as_str() == Some(*name));
        let valid = match kind {
            TaskKind::Fast => ["goal", "next"]
                .iter()
                .all(|key| obj[*key].as_str().is_some_and(|v| !v.trim().is_empty())),
            TaskKind::Summarize => !text.is_empty(),
            _ => {
                if let Some(items) = msg["tool_calls"].as_array().filter(|a| !a.is_empty()) {
                    items.iter().all(|item| {
                        let f = &item["function"];
                        known(&f["name"])
                            && (f["arguments"].is_object()
                                || f["arguments"]
                                    .as_str()
                                    .is_some_and(|a| parse(a).is_object()))
                    })
                } else {
                    known(&obj["action"])
                        || known(&obj["tool"])
                        || obj["plan"].as_array().is_some_and(|a| !a.is_empty())
                }
            }
        };
        let soft_failure =
            !refused && (200..300).contains(&code) && !valid && empty_retry != Some(i);
        let failed = refused || !(200..300).contains(&code) || !valid;
        update(&path, &p.id, |h| {
            h.tokens = h
                .tokens
                .saturating_add(v["usage"]["total_tokens"].as_u64().unwrap_or_else(|| {
                    if code == 200 {
                        (size(&messages) + estimate_tokens(&msg.to_string())) as u64
                    } else {
                        0
                    }
                }));
            if failed && !refused && !soft_failure {
                h.cooldown(code, retry)
            }
        })?;
        if cancel_path(home, &s.run_id).exists() {
            return Ok(());
        }
        // Re-enter selection so the retry observes persisted quotas and call caps.
        if soft_failure {
            empty_retry = Some(i);
            reason = "sent an empty or unreadable reply".into();
            s.event(format!("{} {reason}", p.name));
            continue;
        }
        empty_retry = None;
        if failed {
            blocked[i] = true;
            reason = if refused {
                s.explicit_content_needed = true;
                "declined the request".into()
            } else {
                match code {
                    200..=299 => "sent an empty or unreadable reply".into(),
                    401 | 403 => "denied access. Check the key".into(),
                    404 => "could not find the model".into(),
                    429 => "hit its rate limit".into(),
                    402 => "ran out of credit".into(),
                    0 => "did not respond".into(),
                    _ => format!("returned HTTP {code}"),
                }
            };
            s.event(format!("{} {reason}", p.name));
            s.save(home)?;
            continue;
        }
        reason = "reached its limit".into();
        let text = msg["content"].as_str().unwrap_or_default();
        match kind {
            TaskKind::Fast => {
                let obj = parse(text);
                let goal = obj["goal"].as_str().unwrap_or(text);
                let next = obj["next"].as_str().unwrap_or(text);
                let check = check_drift(&s.goal, expected.as_deref(), goal, next);
                s.event(format!(
                    "Anti-drift check: {} | goal: {:?} | next: {:?}",
                    check.reason,
                    goal.chars().take(200).collect::<String>(),
                    next.chars().take(200).collect::<String>()
                ));
                if !check.ok {
                    s.turns.push(ChatMessage::new(
                        "user",
                        format!(
                            "Refocus on exact goal: {}. Next: {}",
                            s.goal,
                            expected
                                .as_deref()
                                .unwrap_or("Continue from last successful tool result")
                        ),
                    ))
                }
                s.pending_check = false
            }
            TaskKind::Summarize => {
                s.rolling_summary = text.into();
                s.turns.drain(..s.turns.len().saturating_sub(2));
                summarized = true
            }
            _ => {
                act(k, s, &msg).await?;
                s.step_count += 1;
                summarized = false
            }
        }
        s.updated_at_ms = now();
        s.save(home)?
    }
    if s.status == Status::Running && !cancel_path(home, &s.run_id).exists() {
        return Err(OsMiniError::Message(
            "Reached maximum steps before finishing".into(),
        ));
    }
    Ok(())
}
