use super::*;
use crate::mounts::MountTable;

const READ: &[(&str, &str, &str)] = &[
    (
        "project_search",
        "Search workspace files and return up to 5 short matching snippets",
        "query max_results?",
    ),
    ("offer_file", "Offer a workspace file or text for owner review. Supply exactly one of path or text. Does not save or send.", "path? text? name? note?"),
    (
        "vfs_list",
        "List workspace directory (default root)",
        "path?",
    ),
    ("vfs_glob", "Find workspace files e.g. **/*.md", "pattern"),
    (
        "vfs_search",
        "Find files containing literal pattern",
        "pattern glob?",
    ),
    (
        "vfs_read",
        "Read workspace text from zero-based line offset",
        "path offset_line? limit_lines?",
    ),
    (
        "team_read",
        "Recent Team messages, posts and live feed",
        "limit?",
    ),
    (
        "system_info",
        "Inspect PC, workspace, adapters, skills and snapshots",
        "",
    ),
    ("http_fetch", "GET a web page", "url extract_text?"),
    (
        "agent_propose",
        "Propose a new agent for the owner to approve. Nothing is created until the owner approves it in the Agents tab. Use this when the user asks you to make or set up agents; do not write scripts instead.",
        "name instructions description? model?",
    ),
];
const WRITE: &[(&str, &str, &str)] = &[
    (
        "vfs_write",
        "Create or replace workspace file",
        "path content",
    ),
    ("vfs_append", "Append to workspace file", "path content"),
    ("vfs_delete", "Delete workspace file", "path"),
    (
        "skill_run",
        "Run installed skill with input variables",
        "name params?",
    ),
    (
        "team_post",
        "Post to Team chat",
        "message status? reply_to?",
    ),
    ("snapshot_create", "Save workspace restore point", "name?"),
    (
        "native_run",
        "Run PC program with argument array",
        "program args? timeout_ms?",
    ),
    (
        "adapter_run",
        "Run installed browser or PC adapter",
        "tool params?",
    ),
];

const LOCAL_CORE_TOOLS: &[&str] = &[
    "project_search",
    "vfs_read",
    "vfs_write",
    "vfs_list",
    "skill_run",
    "snapshot_create",
    "adapter_run",
    "offer_file",
];

pub(super) fn allowed(a: &Agent, name: &str) -> Option<bool> {
    if a.tool_mode == "off"
        || (name == "http_fetch"
            && (a.private || a.model.trim().eq_ignore_ascii_case("local-private")))
    {
        return None;
    }
    if READ.iter().any(|t| t.0 == name) {
        Some(false)
    } else if matches!(a.tool_mode.as_str(), "ask" | "auto") && WRITE.iter().any(|t| t.0 == name) {
        Some(true)
    } else {
        None
    }
}
pub(super) fn schemas_for(a: &Agent, is_local_run: bool) -> Vec<Value> {
    let mut schemas = Vec::new();
    for &(name, description, fields) in READ.iter().chain(WRITE) {
        if is_local_run && !LOCAL_CORE_TOOLS.contains(&name) {
            continue;
        }
        if allowed(a, name).is_none() {
            continue;
        }
        let mut properties = json!({});
        let mut required = vec![];
        for field in fields.split_whitespace() {
            let key = field.trim_end_matches('?');
            if key == field {
                required.push(key);
            }
            properties[key] = match key {
                "args" => json!({"type":"array","items":{"type":"string"}}),
                "params" => json!({"type":"object"}),
                "extract_text" => json!({"type":"boolean"}),
                "max_results" => json!({"type":"integer","minimum":1,"maximum":5}),
                "timeout_ms" | "limit" | "offset_line" | "limit_lines" => {
                    json!({"type":"integer","minimum":0})
                }
                _ => json!({"type":"string"}),
            };
        }
        schemas.push(json!({"type":"function","function":{
            "name":name,"description":description,
            "parameters":{"type":"object","properties":properties,"required":required}
        }}));
    }
    schemas
}

fn search_workspace_snippets(
    root: &Dir,
    query: &str,
    max_results: usize,
    secrets: &Store,
) -> Vec<Value> {
    if root.is_symlink() {
        return Vec::new();
    }
    let terms: Vec<String> = query
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_ascii_lowercase())
        .collect();
    if terms.is_empty() {
        return Vec::new();
    }
    let phrase = query.trim().to_ascii_lowercase();
    let cap = max_results.clamp(1, 5);
    let mut hits: Vec<(usize, String, usize, String)> = Vec::new();

    for entry in walkdir::WalkDir::new(root)
        .follow_links(false)
        .min_depth(1)
        .max_depth(12)
        .into_iter()
        .filter_entry(|e| {
            let name = e.file_name().to_string_lossy().to_ascii_lowercase();
            !e.path_is_symlink()
                && !name.starts_with('.')
                && !matches!(
                    name.as_str(),
                    "node_modules" | "target" | ".git" | ".cache" | "private-secrets"
                )
        })
        .flatten()
        .take(4000)
    {
        if !entry.file_type().is_file() {
            continue;
        }
        let Ok(meta) = entry.metadata() else { continue };
        if meta.len() > 262_144 {
            continue;
        }
        let path = entry.path();
        let Some(rel_raw) = path.strip_prefix(root).ok().and_then(Dir::to_str) else {
            continue;
        };
        let rel = rel_raw.replace('\\', "/");
        if sensitive(&rel) || !safe(&rel) {
            continue;
        }
        let Ok(bytes) = fs::read(path) else { continue };
        if bytes[..bytes.len().min(4096)].contains(&0) {
            continue;
        }
        let Ok(text) = String::from_utf8(bytes) else {
            continue;
        };
        let rel_lower = rel.to_ascii_lowercase();
        let mut file_hits = 0usize;
        for (idx, line) in text.lines().enumerate() {
            let line_trimmed = line.trim();
            if line_trimmed.is_empty() {
                continue;
            }
            let lower = line_trimmed.to_ascii_lowercase();
            let mut matched_terms = 0usize;
            for term in &terms {
                if lower.contains(term) {
                    matched_terms += 1;
                }
            }
            if matched_terms == 0 {
                continue;
            }
            let mut score = matched_terms * 10;
            if !phrase.is_empty() && lower.contains(&phrase) {
                score += 15;
            }
            if terms.iter().any(|t| rel_lower.contains(t)) {
                score += 3;
            }
            let redacted = secrets.text(line_trimmed);
            let snippet = clip(&redacted, 180);
            hits.push((score, rel.clone(), idx + 1, snippet));
            file_hits += 1;
            if file_hits >= 2 {
                break;
            }
        }
    }

    hits.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)).then_with(|| a.2.cmp(&b.2)));
    hits.into_iter()
        .take(cap)
        .map(|(_, path, line, snippet)| {
            json!({
                "path": path,
                "line": line,
                "snippet": snippet,
            })
        })
        .collect()
}

pub(super) fn sensitive(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.split(['/', '\\']).any(|name| {
        matches!(
            name,
            ".env" | "id_rsa" | "id_ed25519" | "credentials.json" | "auth.json"
                | "connection.json" | "team-client" | "private-secrets"
        ) || name.contains("token") || name.contains("secret") || name.starts_with(".env.")
            || name.ends_with(".key")
            || name.ends_with(".pem")
    })
}

pub(super) async fn execute(
    s: &DashboardState,
    id: &str,
    bot: &str,
    name: &str,
    v: &Value,
    agent: &Agent,
) -> std::result::Result<String, String> {
    let k = &s.kernel;
    let get = |key: &str| v[key].as_str().ok_or_else(|| format!("Missing {key}"));
    let path = v["path"].as_str().unwrap_or("");
    if name.starts_with("vfs_") && MountTable::is_mount_path(path) {
        return Err("Use workspace paths only".into());
    }
    macro_rules! run {
        ($e:expr) => {
            $e.map_err(|e| e.to_string())?
        };
    }
    let data = match name {
        "project_search" => {
            let query = get("query")?.to_owned();
            let max_results = v["max_results"].as_u64().unwrap_or(5).clamp(1, 5) as usize;
            let session = run!(k.session(id));
            let workspace = session.vfs.workspace().to_path_buf();
            let home = k.config().home.clone();
            let store = Store::load(&home).unwrap_or_default();
            let results = tokio::task::spawn_blocking(move || {
                search_workspace_snippets(&workspace, &query, max_results, &store)
            })
            .await
            .map_err(|e| e.to_string())?;
            json!({ "results": results })
        }
        "offer_file" => share::offer(s, id, bot, v).map_err(|(_, e)| e.0["error"].as_str().unwrap_or("Offer failed").to_owned())?,
        "vfs_list" => json!(run!(k.vfs_list(id, path))),
        "vfs_glob" => json!(run!(k.vfs_glob(id, get("pattern")?))
            .into_iter()
            .filter(|p| !MountTable::is_mount_path(p))
            .collect::<Vec<_>>()),
        "vfs_search" => json!(run!(k.vfs_search(
            id,
            v["glob"].as_str().unwrap_or("**"),
            Some(get("pattern")?)
        ))
        .into_iter()
        .filter(|entry| !sensitive(&entry.path))
        .collect::<Vec<_>>()),
        "vfs_read" => {
            if sensitive(path) {
                return Err("Protected file".into());
            }
            let bytes = run!(k.vfs_read(id, get("path")?));
            let text = String::from_utf8_lossy(&bytes);
            if v["offset_line"].is_null() && v["limit_lines"].is_null() {
                return Ok(text.into_owned());
            }
            return Ok(text
                .lines()
                .skip(v["offset_line"].as_u64().unwrap_or(0) as usize)
                .take(v["limit_lines"].as_u64().unwrap_or(4000) as usize)
                .collect::<Vec<_>>()
                .join("\n"));
        }
        "vfs_write" | "vfs_append" | "vfs_delete" => {
            let p = get("path")?;
            run!(match name {
                "vfs_write" => k.vfs_write(id, p, get("content")?.as_bytes()),
                "vfs_append" => k.vfs_append(id, p, get("content")?.as_bytes()),
                _ => k.vfs_delete(id, p),
            });
            json!({"ok":true})
        }
        "team_read" => {
            let mut team = run!(crate::companion::team::chat(State(s.clone())).await).0;
            let mut history = s.companion.history();
            let n = v["limit"].as_u64().unwrap_or(20).min(100) as usize;
            for key in ["messages", "posts"] {
                if let Some(rows) = team[key].as_array_mut() {
                    rows.drain(..rows.len().saturating_sub(n));
                }
            }
            if let Some(rows) = history.as_array_mut() {
                rows.truncate(n)
            }
            json!({"messages":team["messages"],"posts":team["posts"],"feed":history})
        }
        "team_post" => {
            let message = get("message")?;
            let doing = match v["status"].as_str() {
                Some(status) => format!("[{status}] {message}"),
                None => message.to_owned(),
            };
            let p = run!(serde_json::from_value(
                json!({"bot":bot,"doing":doing,"reply_to":v["reply_to"]})
            ));
            run!(crate::companion::team::post(State(s.clone()), Json(p)).await).0
        }
        "agent_propose" => return proposals::propose(&s.kernel.config().home, agent, v),
        "system_info" => {
            json!({"os":std::env::consts::OS,"arch":std::env::consts::ARCH,"session":id,"workspace":run!(k.session(id)).vfs.workspace(),"adapters":k.adapters_list(),"skills":k.skills_list().unwrap_or_default(),"snapshots":k.snapshot_list(id).unwrap_or_default()})
        }
        "snapshot_create" => json!(run!(k.snapshot_create(id, v["name"].as_str()))),
        "native_run" => {
            let args: Vec<String> = run!(serde_json::from_value(
                v.get("args").cloned().unwrap_or(json!([]))
            ));
            let r = run!(
                k.native_run(
                    id,
                    get("program")?,
                    &args,
                    Some(v["timeout_ms"].as_u64().unwrap_or(30000).clamp(1, 120000))
                )
                .await
            );
            if r.status != 0 || r.timed_out {
                return Err(json!(r).to_string());
            }
            json!(r)
        }
        "skill_run" => {
            let vars = run!(serde_json::from_value(
                v.get("params").cloned().unwrap_or(json!({}))
            ));
            let result = run!(k.skills_run(id, get("name")?, vars, false).await);
            if !result.ok {
                return Err(json!(result).to_string());
            }
            json!(result)
        }
        "adapter_run" => json!(run!(
            k.adapter_run(
                id,
                get("tool")?,
                v.get("params").cloned().unwrap_or(json!({}))
            )
            .await
        )),
        "http_fetch" => {
            let r = run!(
                k.http_fetch(
                    id,
                    crate::http_tool::HttpRequest {
                        method: "GET".into(),
                        url: get("url")?.into(),
                        headers: Default::default(),
                        body: None,
                        extract_text: v["extract_text"].as_bool().unwrap_or(true)
                    }
                )
                .await
            );
            return Ok(format!("HTTP {}\n{}", r.status, r.text.unwrap_or(r.body)));
        }
        _ => return Err("Tool unavailable".into()),
    };
    Ok(data.to_string())
}
