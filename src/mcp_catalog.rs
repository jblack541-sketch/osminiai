use crate::{secrets::Store, transfer, Kernel, OsMiniError as E, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use percent_encoding::{percent_decode_str, utf8_percent_encode, NON_ALPHANUMERIC};
use serde_json::{json, Value};
use std::{fs::File, io::Read, path::Path};
use walkdir::WalkDir;

const MAX: usize = 1024 * 1024;
pub(crate) const PROMPTS: [(&str, &str); 4] = [
    ("osminiai_guide","Read the OSminiAI command and tool guide."),
    ("workspace-review", "Inspect the workspace with vfs_list and vfs_read. Summarize its structure and flag risks with file references. Make no changes."),
    ("change-plan", "Use vfs_search and vfs_read to identify affected files. Propose a minimal change plan and concrete verification steps. Wait for confirmation before edits."),
    ("skill-match", "Use skills_list to find relevant skills. Explain the best match, required inputs and possible side effects. Do not run it.")
];

pub fn annotate(mut t: Value) -> Value {
    let name = t["name"].as_str().unwrap_or_default();
    let read = matches!(
        name,
        "team_context"
            | "session_list"
            | "lock_list"
            | "vfs_read"
            | "vfs_list"
            | "vfs_stat"
            | "vfs_search"
            | "vfs_glob"
            | "vfs_diff"
            | "snapshot_list"
            | "snapshot_diff"
            | "native_list"
            | "native_log"
            | "task_status"
            | "task_list"
            | "task_wait"
            | "memory_get"
            | "memory_search"
            | "kernel_info"
            | "mounts_list"
            | "skills_list"
            | "skills_get"
            | "skills_export"
            | "tools_catalog"
            | "tools_list"
            | "recorder_status"
            | "approvals_list"
            | "local_ai_status"
            | "adapters_list"
            | "headless_browser_list_tabs"
    );
    let open = name.starts_with("headless_")
        || name.starts_with("desktop_")
        || name.starts_with("local_ai_")
        || matches!(
            name,
            "native_run"
                | "native_start"
                | "native_stop"
                | "http_fetch"
                | "task_submit"
                | "task_cancel"
                | "skills_run"
                | "tools_install"
                | "tools_remove"
                | "adapters_list"
                | "companion_say"
                | "approvals_decide"
                | "vfs_read"
                | "vfs_list"
                | "vfs_stat"
                | "vfs_glob"
                | "vfs_write"
                | "vfs_append"
                | "vfs_delete"
                | "mounts_list"
        );
    let destructive = !read
        && !matches!(
            name,
            "session_create"
                | "lock_acquire"
                | "lock_release"
                | "vfs_append"
                | "memory_publish"
                | "companion_say"
        );
    if matches!(name, "vfs_write" | "vfs_append" | "vfs_delete") {
        t["inputSchema"]["properties"]["owner"] =
            json!({"type":"string","description":"Owner supplied to lock_acquire"});
    }
    t["annotations"] = json!({"readOnlyHint":read,"destructiveHint":destructive,"idempotentHint":read,"openWorldHint":open});
    t
}

pub fn dispatch(k: &Kernel, method: &str, p: &Value) -> std::result::Result<Value, Value> {
    if method.starts_with("prompts/") {
        let mut result = prompts(method, p)?;
        Store::load(&k.config().home)
            .map_err(|_| json!({"code":-32603,"message":"Prompt unavailable"}))?
            .clean(&mut result);
        return Ok(result);
    }
    if method == "resources/read" && p["uri"] == "osminiai://guide" {
        return Ok(
            json!({"contents":[{"uri":p["uri"],"mimeType":"text/markdown","text":crate::guide::render(false)}]}),
        );
    }
    resources(k, method, p).map_err(
        |_| json!({"code":-32002,"message":"Workspace resource unavailable or exceeds 1 MiB"}),
    )
}

fn prompts(method: &str, p: &Value) -> std::result::Result<Value, Value> {
    if method == "prompts/list" {
        let prompts: Vec<_> = PROMPTS.iter().map(|(name,description)| json!({
            "name":name,
            "description":description,
            "arguments":[{"name":"goal","description":"Optional task or focus","required":false}]
        })).collect();
        return Ok(json!({"prompts":prompts}));
    }
    if method == "prompts/get" {
        let invalid = json!({"code":-32602,"message":"Invalid prompt or arguments"});
        let (_, description) = PROMPTS
            .iter()
            .find(|(name, _)| p["name"] == *name)
            .ok_or_else(|| invalid.clone())?;
        let mut text = if p["name"] == "osminiai_guide" {
            crate::guide::render(false)
        } else {
            description.to_string()
        };
        if let Some(args) = p.get("arguments") {
            for (key, value) in args.as_object().ok_or_else(|| invalid.clone())? {
                if key != "goal" {
                    return Err(invalid);
                }
                let goal = value.as_str().ok_or_else(|| invalid.clone())?;
                text.push_str(&format!("\nGoal: {goal}"));
            }
        }
        return Ok(
            json!({"description":description,"messages":[{"role":"user","content":{"type":"text","text":text}}]}),
        );
    }
    Err(json!({"code":-32601,"message":"Unknown method"}))
}

fn encode(s: &str) -> String {
    const SEGMENT: &percent_encoding::AsciiSet =
        &NON_ALPHANUMERIC.remove(b'.').remove(b'-').remove(b'_');
    utf8_percent_encode(s, SEGMENT).to_string()
}
fn uri(id: &str, path: &str) -> String {
    format!(
        "osminiai://workspace/{}/{}",
        encode(id),
        path.split('/').map(encode).collect::<Vec<_>>().join("/")
    )
}

fn resources(k: &Kernel, method: &str, p: &Value) -> Result<Value> {
    let invalid = || E::Invalid("invalid workspace resource".into());
    let home = &k.config().home;
    let store = Store::load(home)?;
    let read = method == "resources/read";
    let (id, path) = if read {
        let raw = p["uri"]
            .as_str()
            .and_then(|u| u.strip_prefix("osminiai://workspace/"))
            .ok_or_else(invalid)?;
        let (id, path) = raw.split_once('/').ok_or_else(invalid)?;
        let decode = |s: &str| {
            percent_decode_str(s)
                .decode_utf8()
                .map(|s| s.into_owned())
                .map_err(|_| invalid())
        };
        (decode(id)?, decode(path)?)
    } else {
        (
            p.get("session")
                .map_or(Some("default"), Value::as_str)
                .ok_or_else(invalid)?
                .to_owned(),
            String::new(),
        )
    };
    let s = k.session(&id)?;
    if !s.caps.vfs_read || store.text(&id) != id {
        return Err(invalid());
    }
    let root = s.vfs.workspace();
    // Check the session directory itself before traversing any descendants.
    let base = home.canonicalize()?;
    let rel = root.strip_prefix(home).map_err(|_| invalid())?;
    crate::host::checked(&base, rel)?;
    let resolve = |path: &str| {
        let encoded = uri(&id, path);
        if store.text(path) != path || store.text(&encoded) != encoded {
            return Err(invalid());
        }
        let file = transfer::resolve(home, &s.vfs, path, true)?;
        transfer::reject_hardlinks(&file)?;
        Ok(file)
    };
    if read {
        let file = resolve(&path)?;
        if p["uri"] != uri(&id, &path) || !file.is_file() || file.metadata()?.len() > MAX as u64 {
            return Err(invalid());
        }
        let mut bytes = Vec::new();
        File::open(file)?
            .take(MAX as u64 + 1)
            .read_to_end(&mut bytes)?;
        transfer::check(bytes.len(), MAX)?;
        let bytes = store.filter(&mut bytes, true);
        transfer::check(bytes.len(), MAX)?;
        let mut content = json!({"uri":p["uri"]});
        match String::from_utf8(bytes) {
            Ok(text) if !text.contains('\0') => {
                content["text"] = json!(text);
                content["mimeType"] = json!("text/plain")
            }
            other => {
                let bytes = match other {
                    Ok(text) => text.into_bytes(),
                    Err(err) => err.into_bytes(),
                };
                content["blob"] = json!(STANDARD.encode(bytes));
                content["mimeType"] = json!("application/octet-stream")
            }
        }
        return Ok(json!({"contents":[content]}));
    }
    let relative = |file: &Path| -> Option<String> {
        let rel = file.strip_prefix(root).ok()?;
        let parts = rel.iter().map(|s| s.to_str()).collect::<Option<Vec<_>>>()?;
        Some(parts.join("/"))
    };
    let mut files = vec![];
    for entry in WalkDir::new(root)
        .min_depth(1)
        .follow_links(false)
        .into_iter()
        .filter_entry(|e| relative(e.path()).is_some_and(|path| resolve(&path).is_ok()))
        .flatten()
    {
        if entry.file_type().is_file() && entry.metadata().is_ok_and(|m| m.len() <= MAX as u64) {
            let path = relative(entry.path()).ok_or_else(invalid)?;
            files.push(json!({"uri":uri(&id,&path),"name":path}));
        }
    }
    files
        .push(json!({"uri":"osminiai://guide","name":"OSminiAI guide","mimeType":"text/markdown"}));
    Ok(json!({"resources":files}))
}
