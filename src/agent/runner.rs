use super::resources::*;
use super::{context::*, providers::*, *};
use std::collections::BTreeMap;
pub type ProviderTransport =
    Arc<dyn Fn(&Provider, &Value) -> (u16, Option<u64>, Value) + Send + Sync>;
#[derive(Deserialize)]
#[serde(default)]
pub struct RunConfig {
    #[serde(default)]
    pub out_dir: Option<String>,
    pub bot: Option<String>,
    pub job_type: Option<String>,
    pub model: Option<String>,
    pub explicit: Option<bool>,
    pub post_to_team: bool,
    pub session: Option<String>,
    #[serde(skip)]
    pub last_pick: Option<router::ModelPick>,
    pub record: Option<bool>,
    #[serde(alias = "task", alias = "prompt")]
    pub goal: String,
    pub allow_paid: bool,
    pub max_steps: u32,
    pub cap_provider: Option<String>,
    pub max_calls_per_provider: Option<u32>,
    #[serde(alias = "context_tokens")]
    pub min_context_tokens: usize,
    #[serde(skip)]
    pub transport: Option<ProviderTransport>,
    #[serde(skip)]
    pub providers: Option<Vec<Provider>>,
    #[serde(skip)]
    pub resource_probe: Option<Arc<dyn Fn() -> ResourceSnapshot + Send + Sync>>,
    #[serde(skip)]
    pub installed_models: Option<Vec<InstalledLocalModel>>,
}
impl Default for RunConfig {
    fn default() -> Self {
        Self {
            bot: None,
            job_type: None,
            model: None,
            explicit: None,
            post_to_team: false,
            last_pick: None,
            record: None,
            session: None,
            out_dir: None,
            goal: String::new(),
            allow_paid: false,
            max_steps: 20,
            max_calls_per_provider: None,
            cap_provider: None,
            min_context_tokens: 0,
            providers: None,
            resource_probe: None,
            installed_models: None,
            transport: None,
        }
    }
}
pub(super) fn prepare(home: &Path, c: &RunConfig) -> Result<AgentTaskState> {
    if c.goal.trim().is_empty() {
        return Err(OsMiniError::Invalid("Missing goal".into()));
    }
    let mut s = AgentTaskState::new(c.goal.clone());
    router::job(&c.goal, c.min_context_tokens, c.job_type.as_deref())?;
    s.bot = c.bot.clone();
    s.job_type = c.job_type.clone();
    s.model = c.model.clone();
    s.explicit = c.explicit;
    s.post_to_team = c.post_to_team;
    s.last_pick = c.last_pick.clone();
    s.session = c.session.clone();
    s.explicit_content_needed = c.explicit.unwrap_or_else(|| router::explicit(&c.goal));
    s.out_dir = c.out_dir.clone();
    s.allow_paid = c.allow_paid || Settings::read(home)?.allow_paid;
    s.max_steps = c.max_steps;
    s.max_calls_per_provider = c.max_calls_per_provider;
    if c.max_calls_per_provider == Some(0) {
        return Err(OsMiniError::Invalid("Call cap must be positive".into()));
    }
    if let Some(id) = &c.cap_provider {
        let known = |providers: &[Provider]| providers.iter().any(|p| &p.id == id);
        if c.max_calls_per_provider.is_none()
            || !c
                .providers
                .as_deref()
                .map_or_else(|| known(&defaults()), known)
        {
            return Err(OsMiniError::Invalid(
                "cap-provider requires a known provider ID and max-calls-per-provider".into(),
            ));
        }
        s.cap_provider = Some(id.clone());
    }
    s.min_context_tokens = c.min_context_tokens.max(estimate_tokens(&c.goal));
    s.save(home)?;
    Ok(s)
}
pub async fn run_agent_job(k: Arc<Kernel>, c: RunConfig) -> Result<AgentTaskState> {
    let mut s = prepare(&k.config().home, &c)?;
    s.progress = true;
    let lock = begin(&k.config().home, &mut s)?;
    execute(k, s, c, lock).await
}
pub async fn resume_agent_job(k: Arc<Kernel>, id: &str) -> Result<AgentTaskState> {
    let mut s = AgentTaskState::load(&k.config().home, id)?;
    s.progress = true;
    let lock = begin(&k.config().home, &mut s)?;
    execute(k, s, RunConfig::default(), lock).await
}
pub(super) fn cancel_path(home: &Path, id: &str) -> std::path::PathBuf {
    home.join("agent_runs").join(format!("{id}.cancel"))
}
pub(super) fn cancel_job(home: &Path, id: &str) -> Result<AgentTaskState> {
    let mut s = AgentTaskState::load(home, id)?;
    if s.status == Status::Running {
        fs::write(cancel_path(home, id), [])?;
        s.status = Status::Cancelled;
        s.save(home)?
    }
    Ok(s)
}
pub(super) fn begin(home: &Path, s: &mut AgentTaskState) -> Result<fs::File> {
    let lock = fs::File::create(home.join("agent_runs").join(format!("{}.lock", s.run_id)))?;
    lock.try_lock()
        .map_err(|_| OsMiniError::Conflict("Already running".into()))?;
    if s.status == Status::Completed {
        return Ok(lock);
    }
    let cancel = cancel_path(home, &s.run_id);
    if s.status == Status::Cancelled && cancel.exists() {
        fs::remove_file(&cancel)?
    }
    s.status = Status::Running;
    s.error = None;
    s.save(home)?;
    Ok(lock)
}
pub(super) async fn execute(
    k: Arc<Kernel>,
    mut s: AgentTaskState,
    c: RunConfig,
    _lock: fs::File,
) -> Result<AgentTaskState> {
    if s.status == Status::Completed {
        return Ok(s);
    }
    let home = &k.config().home;
    let cancel = cancel_path(home, &s.run_id);
    let result = drive(&k, &mut s, c).await;
    if cancel.exists() {
        s.status = Status::Cancelled
    } else if let Err(e) = result {
        s.status = Status::Failed;
        s.error = Some(e.to_string())
    }
    if s.status == Status::Completed && s.post_to_team {
        if let Some(bot) = &s.bot {
            let msg = s
                .final_answer
                .as_deref()
                .unwrap_or("Completed")
                .chars()
                .take(600)
                .collect::<String>();
            if !matches!(
                crate::companion::team::bot_post(home, bot, &msg, true).await,
                Ok(Some(_))
            ) {
                s.event("Team post unavailable".into());
            }
        }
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
const BROWSER_HELP: &str = r#"Example: {"action":"adapter_run","arguments":{"adapter":"browser","action":"headless_browser_interact","args":{"html_path":"index.html","steps":[{"action":"press","key":"ArrowDown"},{"action":"wait","ms":250},{"action":"screenshot","output":"page.png"}]}}}. Step actions: navigate, press (press_key, key_press, key), wait (wait_ms), screenshot, dump_dom, click, click_ref, type, type_ref, hover, scroll, upload, download, wait_stable, wait_for_selector, wait_enabled, wait_for, page_map, observe, eval_js, init_script, evaluate_on_new_document, set_viewport, sample, save_storage, restore_storage, close_tab, list_tabs."#;

fn schemas() -> Vec<Value> {
    TOOLS.iter().map(|(name,args)|{
        let mut props=json!({});
        for key in args.split_whitespace(){
            props[key]=match key {
                "args" if *name=="osminiai_exec"=>json!({"type":"array","items":{"type":"string"}}),
                "args" if *name=="adapter_run"=>json!({"type":"object","description":BROWSER_HELP}),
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

pub(super) fn stage_output(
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
    let session = s.session.clone();
    let id = session.as_deref().unwrap_or_else(|| k.default_session());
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
            let adapters = k.adapters_list();
            let invalid = || {
                let mut help = format!(
                    "Missing or unknown adapter/action. {BROWSER_HELP} Valid adapters and actions:"
                );
                for info in &adapters {
                    help.push_str(&format!(" {}: {}.", info.id, info.tools.join(", ")));
                }
                OsMiniError::Invalid(help.chars().take(2400).collect())
            };
            let adapter = arg("adapter").map_err(|_| invalid())?;
            let mut args = a.get("args").cloned().unwrap_or(json!({}));
            if let Some(raw) = args.as_str() {
                args = serde_json::from_str(raw).map_err(|e| {
                    OsMiniError::Invalid(format!(
                        "args must be a JSON object ({e}). {BROWSER_HELP}"
                    ))
                })?;
            }
            if !args.is_object() {
                return Err(OsMiniError::Invalid(format!(
                    "args must be an object. {BROWSER_HELP}"
                )));
            }
            let action = match a["action"].as_str() {
                Some("adapter_run") => a["adapter_action"]
                    .as_str()
                    .or_else(|| {
                        (adapter == "browser"
                            && a.get("adapter_action").is_none()
                            && args.get("steps").is_some())
                        .then_some("interact")
                    })
                    .ok_or_else(invalid)?,
                Some(action) => action,
                None => return Err(invalid()),
            };
            let prefix = if adapter == "browser" {
                "headless_browser"
            } else {
                adapter
            };
            let tool = adapters
                .iter()
                .filter(|info| info.id == adapter)
                .flat_map(|info| info.tools.iter().cloned())
                .find(|t| t == action || t == &format!("{prefix}_{action}"))
                .ok_or_else(invalid)?;
            let result = k
                .adapter_run(id, &tool, args)
                .await
                .map_err(|err| match err {
                    OsMiniError::Invalid(reason) if adapter == "browser" => {
                        OsMiniError::Invalid(format!("{reason}. {BROWSER_HELP}"))
                    }
                    OsMiniError::Json(reason) if adapter == "browser" => {
                        OsMiniError::Invalid(format!("{reason}. {BROWSER_HELP}"))
                    }
                    other => other,
                })?;
            json!(result)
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
            match crate::companion::team::bot_post(
                &k.config().home,
                s.bot.as_deref().unwrap_or("agent"),
                arg("message")?,
                false,
            )
            .await?
            {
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
            for path in requested_files(&s.goal) {
                if !k.vfs_stat(id, path).is_ok_and(|stat| stat.is_file) {
                    return Err(OsMiniError::Invalid(format!(
                        "Finish rejected. Requested file {path} is missing or inaccessible. Create {path} with vfs_write before finishing."
                    )));
                }
            }
            s.final_answer = Some(arg("answer")?.into());
            s.status = Status::Completed;
            json!("done")
        }
        _ => return Err(OsMiniError::Invalid("Unknown tool".into())),
    })
}
// Match imperative clauses and explicit destinations. Stop at the first output
// list so source files and examples later in the sentence stay optional.
fn requested_files(goal: &str) -> Vec<&str> {
    use regex_automata::meta::Regex;
    use std::sync::LazyLock;
    const EXTENSIONS: &str =
        "html htm css js jsx ts tsx json jsonl md txt csv tsv xml yaml yml toml
        rs py sh ps1 sql svg png jpg jpeg gif pdf docx xlsx zip log rtf java cpp c h go rb php vue
        webp wav mp3 mp4 ini cfg conf bat cmd cs kt swift lua tex ipynb pptx odt ods dat bin";
    static REQUEST: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?imx)
        (?:^|[.!;,]\s+|\b(?:and|then)\s+)\s*(?:\d+\.\s+)?(?:please\s+)?
        (?:create|write|save)\s+(?:(?:[a-z0-9_-]+\s+){0,12}?(?:in|to|as|into|named|called)\s+|
        (?:(?:a|the)\s+)?(?:new\s+)?file\s+)?",
        )
        .unwrap()
    });
    static FILE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"^(?:["'`][\w ./\\-]+\.[\w]+["'`]|[\w./\\-]+\.\w+)(?:[.,;!]?\s|[.,;!]?$)"#)
            .unwrap()
    });
    static MORE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)^(?:,\s*(?:and\s+)?|\s+and\s+)").unwrap());
    let mut files = Vec::new();
    for request in REQUEST.find_iter(goal) {
        let mut rest = &goal[request.end()..];
        while let Some(m) = FILE.find(rest) {
            let token = rest[m.range()]
                .trim_end()
                .trim_end_matches(['.', ',', ';', '!']);
            let path = token.trim_matches(['"', '\'', '`']);
            // Prefer recognizable file extensions over guessing at host names.
            let ext = path.rsplit('.').next().unwrap().to_ascii_lowercase();
            if !path.starts_with(['/', '\\'])
                && !path.starts_with("www.")
                && EXTENSIONS.split_whitespace().any(|suffix| suffix == ext)
            {
                files.push(path);
            }
            rest = &rest[token.len()..];
            let Some(separator) = MORE.find(rest) else {
                break;
            };
            rest = &rest[separator.end()..];
        }
    }
    files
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
async fn act(k: &Kernel, s: &mut AgentTaskState, msg: &Value) -> Result<bool> {
    let mut rejected_finish = false;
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
    } else if let Some(name) = obj["tool"]
        .as_str()
        .filter(|t| *t == "adapter_run")
        .or(obj["action"].as_str())
        .or(obj["tool"].as_str())
    {
        let args = match name {
            "adapter_run" if obj.get("adapter").is_some() => {
                let mut flat = obj.clone();
                if let Some(inner) = obj.get("arguments") {
                    if inner.get("action").is_some() && obj["action"] == "adapter_run" {
                        flat["action"] = inner["action"].clone();
                    }
                    if obj.get("args").is_none() {
                        flat["args"] = inner.get("args").unwrap_or(inner).clone();
                    }
                }
                flat
            }
            "adapter_run" => obj
                .get("arguments")
                .or_else(|| obj.get("args").filter(|a| a.get("adapter").is_some()))
                .unwrap_or(&obj)
                .clone(),
            "osminiai_exec" => obj.get("arguments").unwrap_or(&obj).clone(),
            _ => obj
                .get("arguments")
                .or_else(|| obj.get("args"))
                .unwrap_or(&obj)
                .clone(),
        };
        calls.push((name, args))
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
        let output = tool(k, s, name, &args).await.map_err(|err| {
            match err {
                OsMiniError::Invalid(reason) if name == "vfs_write" => {
                    let hint = r#"Use string path and content. Example: {"action":"vfs_write","arguments":{"path":"index.html","content":"<p>Hello</p>"}}"#;
                    OsMiniError::Invalid(format!("{reason}. {hint}"))
                }
                other => other,
            }
        });
        let mut detail = json!({"run_id":s.run_id,"tool":name,"ok":output.is_ok(),"provider":s.current_provider});
        if name == "adapter_run" {
            let raw = match &output {
                Ok(value) => value.clone(),
                Err(e) => json!(format!("Error: {e}")),
            };
            s.adapter_results.push(raw.clone());
            detail["result"] = raw;
        }
        k.record(
            "agent_tool",
            Some(k.default_session()),
            match &output {
                Err(err) if name == "finish" => format!("Agent finish failed: {err}"),
                _ => format!("Agent tool: {name}"),
            },
            detail,
        );
        if let Err(err) = &output {
            rejected_finish |= name == "finish";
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
        let view = model_result(name, &result);
        s.turns.push(ChatMessage::new(
            "user",
            format!("{status} {name} {target}.{verify} Result: {view}"),
        ));
        s.last_tool_results.push(ToolResultRecord {
            tool: name.into(),
            result,
        });
        if s.last_tool_results.len() > 5 {
            s.last_tool_results.remove(0);
        }
        if s.status == Status::Completed {
            // execute publishes completion after the optional Team summary.
            break;
        }
        s.save(&k.config().home)?;
    }
    Ok(rejected_finish)
}
pub(super) async fn request(
    client: &reqwest::Client,
    p: &Provider,
    body: &Value,
) -> reqwest::Result<(u16, Option<u64>, Value)> {
    let base = p.base_url.replace("{account_id}", &p.account_id);
    let url = if p.is_local && p.id == "ollama" {
        format!("{}/api/chat", ollama::base(p))
    } else {
        format!("{}/chat/completions", base.trim_end_matches('/'))
    };
    let mut req = client.post(url).json(body);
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
pub(super) fn update(path: &Path, id: &str, f: impl FnOnce(&mut Health)) -> Result<()> {
    let _guard = HEALTH_LOCK.lock().unwrap();
    let mut stats: Stats = load(path)?;
    let h = stats.entry(id.into()).or_default();
    h.refresh();
    f(h);
    save(path, &stats)
}
fn step_kind(s: &AgentTaskState, summarized: bool) -> StepKind {
    if s.pending_check {
        return StepKind::Short;
    }
    if !summarized && s.turns.len() > 12 {
        return StepKind::Summarize;
    }
    let task = s
        .plan
        .iter()
        .find(|p| !p.done)
        .map_or(&s.goal, |p| &p.description)
        .to_ascii_lowercase();
    if task.contains("summar") {
        StepKind::Summarize
    } else if [
        "code",
        "implement",
        "debug",
        "script",
        "program",
        "html",
        "rust",
        "python",
        "refactor",
        "compile",
        "function",
    ]
    .iter()
    .any(|word| task.contains(word))
    {
        StepKind::Code
    } else {
        StepKind::Short
    }
}

#[derive(Default, Serialize, Deserialize)]
struct LocalEnd {
    ended_ms: u64,
    idle: Option<ResourceSnapshot>,
    ollama_model: Option<String>,
    model_mb: u64,
}

pub(super) async fn routing_load(
    eligible: &[(usize, &Provider)],
    snapshot: &mut ResourceSnapshot,
    cfg: &LocalSettings,
    stamp: &std::path::Path,
) -> Vec<LoadedModel> {
    if cfg.policy == LocalPolicy::Never || !snapshot.heavy_apps.is_empty() {
        return vec![];
    }
    let loaded = match eligible
        .iter()
        .find(|(_, p)| p.is_local && p.id == "ollama")
    {
        Some((_, p)) => loaded_models(p).await.unwrap_or_default(),
        None => vec![],
    };
    if let Ok(last) = load::<LocalEnd>(stamp) {
        last.discount(snapshot, cfg, &loaded);
    }
    loaded
}

fn model_mb(loaded: &[LoadedModel], name: Option<&str>) -> u64 {
    loaded
        .iter()
        .find(|m| Some(m.name.as_str()) == name)
        .map_or(0, |m| m.size_vram / (1024 * 1024))
}

impl LocalEnd {
    fn discount(
        &self,
        current: &mut ResourceSnapshot,
        cfg: &LocalSettings,
        loaded: &[LoadedModel],
    ) {
        let Some(idle) = &self.idle else { return };
        if cfg.policy != LocalPolicy::Idle
            || !current.heavy_apps.is_empty()
            || !now()
                .checked_sub(self.ended_ms)
                .is_some_and(|age| age < cfg.settling_seconds.saturating_mul(1000))
        {
            return;
        }
        // Add back only our model on both sides of the comparison.
        let extra = idle
            .vram_free_mb
            .zip(current.vram_free_mb)
            .is_some_and(|(before, after)| {
                before.saturating_add(self.model_mb)
                    > after
                        .saturating_add(model_mb(loaded, self.ollama_model.as_deref()))
                        .saturating_add(512)
            });
        if !extra {
            if let Some(n) = idle.gpu_util_pct.filter(|n| *n <= cfg.max_gpu_util_pct) {
                current.gpu_util_pct = Some(n);
            }
        }
        if let Some(n) = idle.cpu_util_pct.filter(|n| *n <= cfg.max_cpu_util_pct) {
            current.cpu_util_pct = Some(n);
        }
    }
}

async fn drive(k: &Kernel, s: &mut AgentTaskState, c: RunConfig) -> Result<()> {
    let home = &k.config().home;
    let path = home.join("agent_provider_health.json");
    let settings = Settings::read(home)?;
    let transport = c.transport;
    let mut ps = c.providers.unwrap_or_else(|| settings.configured());
    let mut models = if settings.local.policy == LocalPolicy::Never {
        vec![]
    } else {
        match c.installed_models {
            Some(models) => models,
            None => discover(&ps).await,
        }
    };
    let has_local = ps.iter().any(|p| p.is_local && p.enabled);
    let job = router::job(&s.goal, s.min_context_tokens, s.job_type.as_deref())?;
    let pin = router::pin(s.model.as_deref()).map(str::to_owned);
    router::rank(&mut ps, &mut models, job, pin.as_deref());

    let stamp = home.join("agent_local_end.json");
    let mut metadata = BTreeMap::new();
    let mut last_context = None;
    // A context rejection applies through the next action, including its switch check.
    let mut overflow = false;
    let mut last_decision = String::new();
    if s.progress {
        if let Some(tip) = key_tip(&ps) {
            eprintln!("{tip}");
        }
    }
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(90))
        .build()
        .map_err(|_| OsMiniError::Message("HTTP client unavailable".into()))?;
    if s.max_calls_per_provider.is_some() && s.cap_provider.is_none() {
        s.cap_provider = s
            .switches
            .first()
            .map(|e| e.from.clone())
            .or_else(|| s.current_provider.clone());
    }
    let mut rejected_finishes = vec![0u32; ps.len()];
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
        let mut eligible: Vec<_> = ps
            .iter()
            .enumerate()
            .filter(|(i, p)| {
                !blocked[*i]
                    && (!overflow || (!p.is_local && p.free))
                    && !s.cap_reached(&p.id)
                    && p.select(
                        stats.entry(p.id.clone()).or_default(),
                        TaskKind::Plan,
                        min,
                        s.allow_paid,
                        s.explicit_content_needed,
                    )
                    .is_some()
            })
            .collect();
        let mut state = "local_disabled";
        let mut chosen = None;
        let mut routing_note = None;
        let mut free = None;
        let mut loaded = vec![];
        let mut idle = None;
        if overflow {
            routing_note = Some((false, "Local models need more context".to_owned()));
        } else if has_local {
            let sample = || async {
                Ok::<_, OsMiniError>(if settings.local.policy == LocalPolicy::Never {
                    ResourceSnapshot::default()
                } else if let Some(probe) = &c.resource_probe {
                    probe()
                } else {
                    let names = settings.local.heavy_app_names.clone();
                    tokio::task::spawn_blocking(move || probe_with_names(&names))
                        .await
                        .map_err(|e| OsMiniError::Message(e.to_string()))?
                })
            };
            let mut snapshot = sample().await?;
            let cfg = &settings.local;
            free = snapshot.vram_free_mb;
            loaded = routing_load(&eligible, &mut snapshot, cfg, &stamp).await;
            let kind = if s.step_count == 0 && !s.pending_check {
                router::step(job)
            } else {
                step_kind(s, summarized)
            };
            state = router::pc(&snapshot, cfg);
            let decision = router::route_local(
                &mut eligible,
                &snapshot,
                &loaded,
                &settings.local,
                &models,
                kind,
                min,
            );
            if cfg.policy == LocalPolicy::Idle && decision.prefer_local {
                idle = Some(snapshot);
            }
            chosen = decision.selected_model;
            routing_note = Some((
                eligible.first().is_some_and(|(_, p)| p.is_local),
                decision.reason,
            ));
        }
        // Keep the original route available if no other free provider can run.
        if let Some(&(first, _)) = eligible.first() {
            if rejected_finishes[first] >= 3 {
                if let Some(alternative) = eligible
                    .iter()
                    .position(|(idx, provider)| provider.free && rejected_finishes[*idx] < 3)
                {
                    eligible.swap(0, alternative);
                    reason = "repeatedly tried to finish without a valid result".into();
                }
            }
        }
        let (i, base) = eligible.first().copied().ok_or_else(|| {
            OsMiniError::Message(format!("No eligible providers remaining ({reason})"))
        })?;
        let mut selected = base.clone();
        if let Some(model) = chosen.filter(|m| m.provider_id == base.id) {
            selected.model = model.name;
            if let Some(n) = model.context_tokens {
                selected.context_window = selected.context_window.min(n)
            }
        }
        let native = selected.is_local && selected.id == "ollama";
        let switching = s
            .current_provider
            .as_ref()
            .is_some_and(|old| old != &selected.id);
        let pending = s.pending_check || switching;
        let retrying = empty_retry == Some(i);
        let output = if retrying { 8192 } else { 4096 };
        if native {
            selected.fast_model = None;
            if !metadata.contains_key(&selected.model) {
                metadata.insert(selected.model.clone(), ollama::show(&selected).await);
            }
            let weights = models
                .iter()
                .find(|m| m.provider_id == selected.id && m.name == selected.model)
                .and_then(|m| m.size_mb);
            let packet = build_handoff_packet(s, usize::MAX, 12, 0);
            let mut draft = json!({"messages":packet});
            if !pending {
                draft["tools"] = json!(schemas())
            }
            let input = ollama::tokens(&draft) + 128;
            let need = min.max(input + output);
            let choose = |required| {
                ollama::context(
                    &selected,
                    &metadata[&selected.model],
                    weights,
                    free,
                    settings.local.vram_headroom_mb,
                    &loaded,
                    required,
                )
            };
            // A small model may only have room for the standard 2048-token short reply.
            let Some(ctx) = choose(need)
                .or_else(|| choose(min.max(input + 2048)).filter(|n| *n <= 4096 && *n >= 2048))
            else {
                reason =
                    format!("Ollama cannot fit {need} tokens within the model and memory limits");
                k.record(
                    "agent_routing",
                    Some(k.default_session()),
                    &reason,
                    json!({"run_id":s.run_id}),
                );
                s.event(reason.clone());
                overflow = true;
                continue;
            };
            selected.context_window = ctx;
        }
        let p = &selected;
        let expected = s
            .plan
            .iter()
            .find(|x| !x.done)
            .map(|x| x.description.clone());
        let compact_window = p.context_window.min(2_000);
        let window = if pending && !native {
            compact_window
        } else {
            p.context_window
        };

        let reserve = if p.context_window <= 4_000 {
            2048
        } else {
            output.min(p.context_window / 2)
        };
        // Compact checks limit input independently of the reasoning budget.
        let input_reserve = if pending && !native {
            window / 8
        } else {
            reserve
        };
        let mut messages = build_handoff_packet(s, window, 12, input_reserve);
        let kind = if pending {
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
            TaskKind::Fast => {
                "Reply with only one JSON object containing nonempty goal and next strings. Identify the next unfinished action. Do not act."
            }
            TaskKind::Summarize => {
                "Return a nonempty text summary of completed work and the next unfinished action. Do not act."
            }
            _ => {
                "Use native tool_calls or one JSON object with action and arguments. No prose or tool markers. Continue with the next unfinished action. Do not repeat completed work. If done, return finish with an answer."
            }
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
        let mut body = json!({"model":model,"messages":messages,"max_tokens":reserve});
        if matches!(kind, TaskKind::Plan | TaskKind::Code) && p.context_window > 4_000 {
            body["tools"] = json!(schemas())
        }
        if native {
            if ollama::tokens(&body) + reserve > p.context_window {
                reason = "Ollama cannot fit the complete request in local context".into();
                k.record(
                    "agent_routing",
                    Some(k.default_session()),
                    &reason,
                    json!({"run_id":s.run_id}),
                );
                s.event(reason.clone());
                overflow = true;
                continue;
            }
            let choice = (model.clone(), p.context_window);
            if last_context.as_ref() != Some(&choice) {
                let note = format!(
                    "Using {} tokens of context for Ollama ({model})",
                    p.context_window
                );
                k.record(
                    "agent_routing",
                    Some(k.default_session()),
                    &note,
                    json!({"run_id":s.run_id}),
                );
                s.event(note);
                last_context = Some(choice);
            }
        }
        if s.last_pick
            .as_ref()
            .is_none_or(|x| x.provider_id != p.id || x.model != model)
        {
            let pick = router::describe(
                p,
                &model,
                job,
                pin.is_some(),
                state,
                routing_note
                    .as_ref()
                    .filter(|(local, _)| !local)
                    .map(|(_, note)| note.as_str()),
            );
            router::record_pick_activity(k, s.bot.as_deref(), &pick);
            s.last_pick = Some(pick);
        }
        if let Some((_, note)) = routing_note.filter(|(local, _)| *local == p.is_local) {
            if last_decision != note {
                k.record(
                    "agent_routing",
                    Some(k.default_session()),
                    &note,
                    json!({"run_id":s.run_id,"step":s.step_count+1}),
                );
                s.event(note.clone());
                last_decision = note;
            }
        }
        if let Some(old) = s.current_provider.clone().filter(|x| *x != p.id) {
            let from = ps.iter().find(|q| q.id == old).map_or(&old, |q| &q.name);
            let cause = if reason == "reached its limit"
                && !s.cap_reached(&old)
                && ps.iter().any(|q| q.id == old && (q.is_local || p.is_local))
            {
                "local routing changed".to_owned()
            } else if reason.starts_with("Ollama ") {
                reason.clone()
            } else {
                format!("{from} {reason}")
            };
            let message = format!(
                "Switched from {from} to {} ({cause}), context carried over.",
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
        let stage = match kind {
            TaskKind::Fast => "Checking the goal after switching models".into(),
            TaskKind::Summarize => "Summarizing progress".into(),
            _ => format!("Step {}", s.step_count + 1),
        };
        s.event(format!("{stage} with {} ({model})", p.name));
        s.current_model = Some(model.clone());
        s.updated_at_ms = now();
        s.save(home)?;
        let (code, retry, v) = loop {
            if native {
                body = ollama::native(&body, p.context_window);
            }
            if s.max_calls_per_provider.is_some()
                && s.cap_provider.get_or_insert_with(|| p.id.clone()) == &p.id
            {
                s.capped_calls += 1;
                s.save(home)?;
            }
            update(&path, &p.id, |h| h.requests += 1)?;
            let response = match &transport {
                Some(send) => Ok(send(p, &body)),
                None => request(&client, p, &body).await,
            };
            let mut result = response.unwrap_or((0, None, Value::Null));
            if p.is_local && (200..300).contains(&result.0) && result.2.get("error").is_none() {
                let ollama_model = native.then(|| model.clone());
                let mut baseline = idle.take();
                let mut baseline_model_mb = model_mb(&loaded, ollama_model.as_deref());
                // Ollama uses additional GPU memory that /api/ps does not report.
                // Measure after the call so that overhead is not mistaken for another app.
                if native && transport.is_none() {
                    if let Some(base) = baseline.as_mut() {
                        let names = settings.local.heavy_app_names.clone();
                        let after = tokio::task::spawn_blocking(move || {
                            crate::agent::resources::probe_with_names(&names)
                        })
                        .await
                        .ok();
                        let after_loaded = loaded_models(p).await.unwrap_or_default();
                        let after_mb = model_mb(&after_loaded, ollama_model.as_deref());
                        if let Some(after) = after {
                            if after.vram_free_mb.is_some() && after_mb > 0 {
                                base.vram_free_mb = after.vram_free_mb;
                                base.vram_used_mb = after.vram_used_mb;
                                baseline_model_mb = after_mb;
                            }
                        }
                    }
                }
                let _ = save(
                    &stamp,
                    &LocalEnd {
                        ended_ms: now(),
                        idle: baseline,
                        model_mb: baseline_model_mb,
                        ollama_model,
                    },
                );
                result.2 = ollama::normalize(result.2);
            }
            // Only normal steps carry schemas. The compact retry cannot retry again.
            if native
                || result.0 != 413
                || body.get("tools").is_none()
                || p.daily_request_limit
                    .is_some_and(|limit| stats[&p.id].requests + 1 >= limit)
                || s.cap_reached(&p.id)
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
        let code = if native && v.get("error").is_some() && (200..300).contains(&code) {
            500
        } else {
            code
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
            if native && code == 413 {
                overflow = true;
                reason = "Ollama rejected the complete request as too large".into();
                s.event(reason.clone());
                continue;
            }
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
                if act(k, s, &msg).await? {
                    rejected_finishes[i] += 1;
                } else {
                    rejected_finishes[i] = 0;
                }
                overflow = false;
                s.step_count += 1;
                summarized = false
            }
        }
        s.updated_at_ms = now();
        if s.status != Status::Completed {
            s.save(home)?;
        }
    }
    if s.status == Status::Running && !cancel_path(home, &s.run_id).exists() {
        return Err(OsMiniError::Message(
            "Reached maximum steps before finishing".into(),
        ));
    }
    Ok(())
}

#[test]
fn explicit_output_paths() {
    assert_eq!(
        requested_files("Create summary.md from notes.txt"),
        ["summary.md"]
    );
    assert_eq!(
        requested_files("Create 'site/index.html' and `site/style.css`."),
        ["site/index.html", "site/style.css"]
    );
    assert_eq!(
        requested_files("Save the result to report.md."),
        ["report.md"]
    );
    for goal in [
        "Delete old.txt",
        "Create example.com",
        "How do I write index.html?",
        "Summarize input.md",
    ] {
        assert!(requested_files(goal).is_empty());
    }
}
