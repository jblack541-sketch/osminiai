//! Owner-only exports. All paths (including saved offers) are checked again on use.
use super::*;
use crate::{companion::team, host, transfer, vfs::Vfs};
use axum::{
    body::{Body, Bytes},
    response::IntoResponse,
    extract::Query,
    http::{header, HeaderValue},
    response::Response as HttpResponse,
};
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use sha2::{Digest, Sha256};
use std::{
    fs::{File, OpenOptions},
    io::{ErrorKind, Read, Seek, Write},
    path::PathBuf,
};

const MIB: u64 = 1 << 20;
const MAX: u64 = 4096 * MIB;
const ZIP: u64 = 1024 * MIB;
const TEAM: u64 = 8 * MIB;
const AGENT: u64 = 64 * MIB;
const MAX_OFFER_TEXT: usize = 4 * 1024 * 1024;
const MAX_OFFERS: usize = 50;

const RFC5987: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'!')
    .remove(b'#')
    .remove(b'$')
    .remove(b'&')
    .remove(b'+')
    .remove(b'-')
    .remove(b'.')
    .remove(b'^')
    .remove(b'_')
    .remove(b'`')
    .remove(b'|')
    .remove(b'~');

pub(super) fn routes() -> Router<DashboardState> {
    Router::new()
        .route("/api/share/preview", get(preview))
        .route("/api/share/download", get(download))
        .route("/api/share/save", post(save))
        .route("/api/share/targets", get(targets))
        .route("/api/share/send/preview", post(review))
        .route("/api/share/send", post(send))
        .route("/api/share/offers", get(offers))
        .route("/api/share/offers/{id}/dismiss", post(dismiss))
        .route_layer(axum::middleware::from_fn(team::local_only))
}

fn bad(message: &str) -> Error {
    error(StatusCode::BAD_REQUEST, message)
}
fn unsafe_path(_: impl std::fmt::Debug) -> Error {
    bad("Choose a regular workspace file or folder without links or mount paths.")
}
fn missing() -> Error {
    error(StatusCode::NOT_FOUND, "This item is no longer available.")
}
fn field<'a>(v: &'a Value, key: &str) -> Result<&'a str> {
    v[key]
        .as_str()
        .filter(|x| !x.is_empty())
        .ok_or_else(|| bad("Missing share details."))
}
/// True when this agent's model runs online, so anything it reads can leave this PC.
/// Only local-private on the local router, and local Ollama models (not ":cloud" ones), stay on the PC.
fn cloud(a: &Agent) -> bool {
    let model = a.model.trim().to_ascii_lowercase();
    if a.base_url == STACK {
        return model != "local-private";
    }
    if a.base_url == OLLAMA {
        return model.contains("cloud");
    }
    true
}
fn store(s: &DashboardState) -> Result<Store> {
    Ok(s.companion
        .redact_access_tokens(Store::load(&s.kernel.config().home).map_err(io)?))
}
fn check(path: &str) -> Result<()> {
    transfer::validate(path).map_err(unsafe_path)?;
    if internal(path) {
        return Err(bad(
            "OSminiAI's own internal files, such as connection files, cannot be saved, downloaded or sent.",
        ));
    }
    if path
        .split('/')
        .next()
        .unwrap_or("")
        .eq_ignore_ascii_case("mounts")
    {
        return Err(unsafe_path(()));
    }
    Ok(())
}
/// OSminiAI's own private files. These stay out of reach even if a copy sits in the workspace.
fn internal(path: &str) -> bool {
    path.to_ascii_lowercase().split(['/', '\\']).any(|name| {
        matches!(
            name,
            "connection.json" | "team-client" | "private-secrets" | "agents.json" | "share-offers.json"
        ) || name.starts_with("connection.json.")
    })
}

/// Files whose names suggest they hold passwords or keys. These are allowed after one warning.
fn key_like(path: &str) -> bool {
    path.to_ascii_lowercase().split(['/', '\\']).any(|name| {
        matches!(
            name,
            ".env" | "id_rsa" | "id_ed25519" | "credentials.json" | "auth.json"
        ) || name.starts_with(".env.")
            || name.ends_with(".key")
            || name.ends_with(".pem")
            || name.contains("token")
            || name.contains("secret")
            || name.contains("password")
    })
}

fn key_warning(files: &[String]) -> String {
    if files.len() == 1 {
        format!(
            "{} may contain passwords or keys. Continue only if you want to include it.",
            files[0]
        )
    } else {
        format!(
            "These files may contain passwords or keys: {}. Continue only if you want to include them.",
            files.join(", ")
        )
    }
}

fn filename(name: &str) -> Result<&str> {
    if name.contains('/') {
        return Err(bad("Use a file name without folders."));
    }
    check(name)?;
    Ok(name)
}
fn workspace(s: &DashboardState, session: Option<&str>, write: bool) -> Result<Vfs> {
    let session = s
        .kernel
        .session(session.unwrap_or(s.kernel.default_session()))
        .map_err(unsafe_path)?;
    if !session.caps.vfs_read || write && !session.caps.vfs_write {
        return Err(bad("This workspace does not allow that action."));
    }
    let home = s.kernel.config().home.canonicalize().map_err(io)?;
    host::checked(
        &home,
        &Dir::new("sessions").join(&session.id).join("workspace"),
    )
    .map_err(unsafe_path)?;
    Ok(session.vfs)
}
fn resolve(home: &Dir, vfs: &Vfs, path: &str) -> Result<PathBuf> {
    check(path)?;
    let full = transfer::resolve(home, vfs, path, true).map_err(unsafe_path)?;
    transfer::reject_hardlinks(&full).map_err(unsafe_path)?;
    Ok(full)
}
fn regular(path: &Dir) -> Result<File> {
    let meta = fs::symlink_metadata(path).map_err(|e| {
        if e.kind() == ErrorKind::NotFound {
            missing()
        } else {
            unsafe_path(e)
        }
    })?;
    if !meta.is_file() {
        return Err(unsafe_path(()));
    }
    transfer::reject_hardlinks(path).map_err(unsafe_path)?;
    File::open(path).map_err(|_| missing())
}

fn ascii_fallback(name: &str) -> String {
    let ext = Dir::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .filter(|e| !e.is_empty() && e.len() <= 16 && e.bytes().all(|b| b.is_ascii_alphanumeric()));
    let stem_raw = Dir::new(name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(name);
    let safe_stem: String = stem_raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || "._- ".contains(*c))
        .take(80)
        .collect();
    let safe_stem = safe_stem.trim_matches(['.', ' ']);
    let candidate = match (safe_stem.is_empty(), ext) {
        (false, Some(e)) => format!("{safe_stem}.{e}"),
        (false, None) => safe_stem.to_owned(),
        (true, Some(e)) => format!("download.{e}"),
        (true, None) => "download.bin".to_owned(),
    };
    team::safe_name(&candidate)
}

fn disposition(name: &str) -> String {
    let ascii = ascii_fallback(name);
    let utf8 = utf8_percent_encode(name, RFC5987);
    format!("attachment; filename=\"{ascii}\"; filename*=UTF-8''{utf8}")
}

fn limits_json() -> Value {
    json!({"team": TEAM, "agent": AGENT, "zip": ZIP, "file": MAX})
}

struct Export {
    file: File,
    size: u64,
    name: String,
    formats: Vec<&'static str>,
    hidden: usize,
    private: Option<String>,
    /// Workspace files in this export whose names suggest passwords or keys.
    key_files: Vec<String>,
}
impl Export {
    fn new(mut file: File, name: &str) -> Result<Self> {
        let size = file.metadata().map_err(io)?.len();
        if size > MAX {
            return Err(bad("Single files can be up to 4 GiB."));
        }
        file.rewind().map_err(io)?;
        Ok(Self {
            file,
            size,
            name: filename(name)?.into(),
            formats: vec!["original"],
            hidden: 0,
            private: None,
            key_files: vec![],
        })
    }
    fn text_preview(&mut self) -> Result<Option<String>> {
        let mut bytes = vec![];
        (&mut self.file)
            .take(2048)
            .read_to_end(&mut bytes)
            .map_err(io)?;
        self.file.rewind().map_err(io)?;
        let valid = match std::str::from_utf8(&bytes) {
            Ok(s) => Some(s),
            Err(e) if e.error_len().is_none() => std::str::from_utf8(&bytes[..e.valid_up_to()]).ok(),
            Err(_) => None,
        };
        Ok(valid.filter(|s| !s.contains('\0')).map(|s| clip(s, 400)))
    }
    fn info(&mut self, kind: &str) -> Result<Value> {
        let preview = self.text_preview()?;
        Ok(json!({
            "name": self.name,
            "size": self.size,
            "kind": kind,
            "formats": self.formats,
            "hidden_count": self.hidden,
            "text_preview": preview,
            "limits": limits_json(),
            "key_files": self.key_files,
            "key_warning": (!self.key_files.is_empty()).then(|| key_warning(&self.key_files)),
        }))
    }
    fn copy(&mut self, out: &mut impl Write) -> Result<()> {
        self.file.rewind().map_err(io)?;
        if std::io::copy(&mut (&mut self.file).take(self.size), out).map_err(io)? != self.size {
            return Err(bad("File changed. Please review it again."));
        }
        Ok(())
    }
}

fn files(s: &DashboardState, session: Option<&str>, paths: &[String]) -> Result<Export> {
    let home = &s.kernel.config().home;
    let vfs = workspace(s, session, false)?;
    let first = paths.first().ok_or_else(missing)?;
    let root = resolve(home, &vfs, first)?;
    let meta = fs::symlink_metadata(&root).map_err(|e| {
        if e.kind() == ErrorKind::NotFound {
            missing()
        } else {
            unsafe_path(e)
        }
    })?;
    let base = first.rsplit('/').next().unwrap();
    if paths.len() == 1 && !meta.is_dir() {
        let mut out = Export::new(regular(&root)?, base)?;
        if key_like(first) {
            out.key_files.push(first.clone());
        }
        return Ok(out);
    }
    let mut flagged = Vec::new();
    let mut zip = zip::ZipWriter::new(tempfile::tempfile_in(home).map_err(io)?);
    let opts = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Stored);
    let mut remaining = ZIP;
    let mut seen = std::collections::BTreeSet::new();
    for path in paths {
        let root = resolve(home, &vfs, path)?;
        let meta = fs::symlink_metadata(&root).map_err(|e| {
            if e.kind() == ErrorKind::NotFound {
                missing()
            } else {
                unsafe_path(e)
            }
        })?;
        if meta.is_symlink() {
            return Err(unsafe_path(()));
        }
        for item in walkdir::WalkDir::new(&root)
            .follow_root_links(false)
            .sort_by_file_name()
        {
            let item = item.map_err(unsafe_path)?;
            if item.file_type().is_symlink() {
                return Err(unsafe_path(()));
            }
            let suffix = item.path().strip_prefix(&root).map_err(unsafe_path)?;
            let mut rel = path.clone();
            for part in suffix {
                rel.push('/');
                rel.push_str(part.to_str().ok_or_else(|| unsafe_path(()))?);
            }
            if !seen.insert(rel.clone()) {
                continue;
            }
            if seen.len() > 65000 {
                return Err(bad("Select fewer than 65,000 files and folders."));
            }
            let full = resolve(home, &vfs, &rel)?;
            if item.file_type().is_dir() {
                zip.add_directory(rel, opts).map_err(io)?;
                continue;
            }
            let mut file = regular(&full)?;
            if key_like(&rel) {
                flagged.push(rel.clone());
            }
            let len = file.metadata().map_err(io)?.len();
            remaining = remaining
                .checked_sub(len)
                .ok_or_else(|| bad("A ZIP can include up to 1 GiB of input files."))?;
            zip.start_file(rel, opts).map_err(io)?;
            if std::io::copy(&mut (&mut file).take(len), &mut zip).map_err(io)? != len {
                return Err(missing());
            }
        }
    }
    let name = if paths.len() == 1 {
        format!("{base}.zip")
    } else {
        "workspace.zip".into()
    };
    let mut out = Export::new(zip.finish().map_err(io)?, &name)?;
    out.key_files = flagged;
    Ok(out)
}

fn fenced(text: &str) -> Option<(&'static str, &str)> {
    let (lang, body) = text.trim().strip_prefix("```")?.split_once('\n')?;
    let body = body.strip_suffix("```")?;
    if !body.ends_with('\n') || body.contains("```") || lang.contains('`') {
        return None;
    }
    let ext = match lang.trim().to_ascii_lowercase().as_str() {
        "python" | "py" => "py",
        "rust" | "rs" => "rs",
        "javascript" | "js" => "js",
        "typescript" | "ts" => "ts",
        "html" => "html",
        "css" => "css",
        "json" => "json",
        "glsl" => "glsl",
        "wgsl" => "wgsl",
        "bash" | "sh" | "shell" => "sh",
        "cpp" | "c++" => "cpp",
        "c" => "c",
        "sql" => "sql",
        "yaml" | "yml" => "yaml",
        "toml" => "toml",
        "xml" | "svg" => "xml",
        "go" => "go",
        "java" => "java",
        "markdown" | "md" => "md",
        _ => "txt",
    };
    Some((ext, body))
}
fn text_export(
    home: &Dir,
    stem: &str,
    text: &str,
    format: Option<&str>,
    chat: Option<&[Value]>,
) -> Result<Export> {
    let mut formats = if chat.is_some() {
        vec!["md", "json"]
    } else {
        vec!["md", "txt"]
    };
    let code = fenced(text).filter(|_| chat.is_none());
    if code.is_some() {
        formats.push("code");
    }
    let format = format.unwrap_or("md");
    if !formats.contains(&format) {
        return Err(bad("Choose an available format."));
    }
    let mut file = tempfile::tempfile_in(home).map_err(io)?;
    let mut hidden = text.matches("[REDACTED]").count();
    let mut ext = format;
    match (format, chat, code) {
        ("json", Some(messages), _) => {
            let raw = serde_json::to_string(messages).map_err(io)?;
            hidden = hidden.max(raw.matches("[REDACTED]").count());
            let mut data = json!({"messages": messages});
            if hidden > 0 {
                data["note"] = json!(format!("Some private text was hidden ({hidden})."));
            }
            serde_json::to_writer_pretty(&file, &data).map_err(io)?;
        }
        ("code", _, Some((suffix, body))) => {
            ext = suffix;
            file.write_all(body.as_bytes()).map_err(io)?;
        }
        _ => {
            file.write_all(text.as_bytes()).map_err(io)?;
            if hidden > 0 {
                write!(file, "\n\nSome private text was hidden ({hidden}).\n").map_err(io)?;
            }
        }
    }
    let mut out = Export::new(file, &format!("{stem}.{ext}"))?;
    out.hidden = hidden;
    out.formats = formats;
    Ok(out)
}

fn offer_db<T>(home: &Dir, write: bool, f: impl FnOnce(&mut Vec<Value>) -> Result<T>) -> Result<T> {
    static LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());
    let _guard = LOCK.lock();
    fs::create_dir_all(home).map_err(io)?;
    let path = home.join("share-offers.json");
    let mut items: Vec<Value> = match fs::read(&path) {
        Ok(data) => serde_json::from_slice(&data).map_err(io)?,
        Err(e) if e.kind() == ErrorKind::NotFound => vec![],
        Err(e) => return Err(io(e)),
    };
    let value = f(&mut items)?;
    if write {
        let tmp = tempfile::NamedTempFile::new_in(home).map_err(io)?;
        serde_json::to_writer(&tmp, &items).map_err(io)?;
        tmp.persist(path).map_err(io)?;
    }
    Ok(value)
}

pub(super) fn offer(s: &DashboardState, session: &str, bot: &str, v: &Value) -> Result<Value> {
    let home = &s.kernel.config().home;
    let path = v["path"].as_str().map(str::trim).filter(|x| !x.is_empty());
    let text = v["text"].as_str().filter(|x| !x.is_empty());
    if path.is_some() == text.is_some() {
        return Err(bad("Supply either path or text, not both."));
    }
    let name = match v["name"].as_str().map(str::trim).filter(|x| !x.is_empty()) {
        Some(n) => Some(filename(n)?.to_owned()),
        None => None,
    };
    let note = v["note"].as_str().map(str::trim).filter(|x| !x.is_empty());
    if let Some(p) = path {
        let _ = files(s, Some(session), &[p.to_owned()])?;
    }
    if let Some(t) = text {
        if t.len() > MAX_OFFER_TEXT {
            return Err(bad("Offered text can be up to 4 MiB."));
        }
    }
    let secrets = store(s)?;
    let agent_clean = secrets.text(bot);
    let is_private = db(home, false, |rows| {
        Ok(rows
            .iter()
            .find(|r| r.agent.name == bot || secrets.text(&r.agent.name) == agent_clean)
            .is_some_and(|r| !cloud(&r.agent)))
    })
    .unwrap_or(false);
    let offer_id = uuid::Uuid::new_v4().to_string();
    let created_at = chrono::Utc::now().timestamp();
    let mut item = json!({
        "id": offer_id,
        "agent": agent_clean,
        "session": session,
        "created_at": created_at,
        "private": is_private,
    });
    if let Some(p) = path {
        item["path"] = json!(p);
    }
    if let Some(t) = text {
        item["text"] = json!(secrets.text(t));
    }
    if let Some(n) = name {
        item["name"] = json!(n);
    }
    if let Some(n) = note {
        item["note"] = json!(clip(&secrets.text(n), 500));
    }
    offer_db(home, true, |items| {
        items.push(item);
        while items.len() > MAX_OFFERS {
            items.remove(0);
        }
        Ok(())
    })?;
    Ok(json!({
        "ok": true,
        "id": offer_id,
        "message": "Offer added for owner review. It was not saved or sent."
    }))
}

fn export(s: &DashboardState, src: &Value, format: Option<&str>) -> Result<Export> {
    let home = &s.kernel.config().home;
    let format = format.or_else(|| src["format"].as_str());
    let kind = field(src, "kind")?;
    match kind {
        "workspace" => files(
            s,
            src["session"].as_str(),
            &serde_json::from_value::<Vec<String>>(src["paths"].clone()).map_err(unsafe_path)?,
        ),
        "team_file" => {
            let id = filename(field(src, "id")?)?;
            let item = s.companion.team().share_item(kind, id).ok_or_else(missing)?;
            let path = host::checked(
                &home.canonicalize().map_err(io)?,
                &Dir::new("team").join(id),
            )
            .map_err(unsafe_path)?;
            let name = field(&item, "name")?.to_owned();
            let mut out = Export::new(regular(&path)?, &name)?;
            if key_like(&name) {
                out.key_files.push(name);
            }
            Ok(out)
        }
        "team_post" | "team_message" => {
            let item = s
                .companion
                .team()
                .share_item(kind, field(src, "id")?)
                .ok_or_else(missing)?;
            text_export(
                home,
                "team",
                &store(s)?.text(item.as_str().ok_or_else(missing)?),
                format,
                None,
            )
        }
        "agent_chat" | "agent_message" => {
            let id = field(src, "agent")?;
            let mut r = db(home, false, |rows| Ok(find(rows, id)?.clone()))?;
            let secrets = store(s)?.with_tokens([r.agent.key(home)]);
            for message in &mut r.messages {
                secrets.clean(message);
            }
            let mut out = if kind == "agent_message" {
                let index = src["index"].as_u64().ok_or_else(missing)? as usize;
                let msg = r.messages.get(index).ok_or_else(missing)?;
                let content = msg["content"].as_str().ok_or_else(missing)?;
                text_export(home, "message", content, format, None)?
            } else {
                let text = r
                    .messages
                    .iter()
                    .map(|m| {
                        format!(
                            "## {}\n\n{}",
                            m["role"].as_str().unwrap_or(""),
                            m["content"].as_str().unwrap_or("")
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n\n");
                text_export(home, "chat", &text, format, Some(&r.messages))?
            };
            if !cloud(&r.agent) {
                out.private = Some(r.agent.name);
            }
            Ok(out)
        }
        "run_output" => {
            let mut log = crate::companion::launch::export_log(&s.companion, field(src, "id")?)
                .ok_or_else(missing)?;
            let secrets = store(s)?;
            let mut file = tempfile::tempfile_in(home).map_err(io)?;
            let mut pending = Vec::new();
            let mut buf = [0; 65536];
            let mut hidden = 0;
            let mut total = 0u64;
            loop {
                let n = log.read(&mut buf).map_err(io)?;
                total += n as u64;
                if total > MAX {
                    return Err(bad("Run outputs can be up to 4 GiB."));
                }
                pending.extend_from_slice(&buf[..n]);
                let bytes = secrets.filter(&mut pending, n == 0);
                hidden += String::from_utf8_lossy(&bytes)
                    .matches("[REDACTED]")
                    .count();
                file.write_all(&bytes).map_err(io)?;
                if n == 0 {
                    break;
                }
            }
            if hidden > 0 {
                writeln!(file, "\nSome private text was hidden ({hidden}).").map_err(io)?;
            }
            let mut out = Export::new(file, "run-output.txt")?;
            out.hidden = hidden;
            Ok(out)
        }
        "offer" => {
            let id = field(src, "id")?;
            let item = offer_db(home, false, |items| {
                items
                    .iter()
                    .find(|v| v["id"] == id)
                    .cloned()
                    .ok_or_else(missing)
            })?;
            let mut out = if let Some(path) = item["path"].as_str() {
                files(s, item["session"].as_str(), &[path.into()])?
            } else {
                text_export(
                    home,
                    "offer",
                    &store(s)?.text(field(&item, "text")?),
                    format,
                    None,
                )?
            };
            if item["private"].as_bool().unwrap_or(false) {
                if let Some(agent) = item["agent"].as_str() {
                    out.private = Some(agent.to_owned());
                }
            }
            if let Some(name) = item["name"].as_str() {
                let name = filename(name)?;
                out.name = if item["path"].is_string() || format.is_none() {
                    name.into()
                } else if let Some(ext) = Dir::new(&out.name).extension() {
                    Dir::new(name)
                        .with_extension(ext)
                        .to_string_lossy()
                        .into_owned()
                } else {
                    name.into()
                };
            }
            Ok(out)
        }
        _ => Err(bad("Unknown source.")),
    }
}

fn split_name(file_name: &str) -> (&str, &str) {
    match file_name.rfind('.') {
        Some(idx) if idx > 0 => (&file_name[..idx], &file_name[idx..]),
        _ => (file_name, ""),
    }
}

fn save_unique(
    home: &Dir,
    vfs: &Vfs,
    desired_rel: &str,
    exp: &mut Export,
) -> Result<(String, bool, PathBuf)> {
    check(desired_rel)?;
    let (dir_opt, base) = match desired_rel.rsplit_once('/') {
        Some((d, b)) => (Some(d), b),
        None => (None, desired_rel),
    };
    let (stem, ext) = split_name(base);
    for n in 1..=10000u32 {
        let candidate = if n == 1 {
            base.to_owned()
        } else {
            format!("{stem} ({n}){ext}")
        };
        let rel = match dir_opt {
            Some(d) => format!("{d}/{candidate}"),
            None => candidate,
        };
        let full = resolve(home, vfs, &rel)?;
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent).map_err(io)?;
        }
        // Re-verify after directory creation so no symlink race can occur.
        let full = resolve(home, vfs, &rel)?;
        match OpenOptions::new().write(true).create_new(true).open(&full) {
            Ok(mut out) => {
                if let Err(err) = exp.copy(&mut out) {
                    let _ = fs::remove_file(&full);
                    return Err(err);
                }
                return Ok((rel, n > 1, full));
            }
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(io(e)),
        }
    }
    Err(bad("Too many files with that name. Choose a different name."))
}

fn stream_file(file: File, remaining: u64) -> Body {
    let file = tokio::fs::File::from_std(file);
    let stream = futures_util::stream::try_unfold(
        (file, remaining),
        |(mut file, left)| async move {
            if left == 0 {
                return Ok::<_, std::io::Error>(None);
            }
            let chunk_size = left.min(65536) as usize;
            let mut buf = vec![0u8; chunk_size];
            use tokio::io::AsyncReadExt;
            let n = file.read(&mut buf).await?;
            if n == 0 {
                return Ok(None);
            }
            buf.truncate(n);
            Ok(Some((Bytes::from(buf), (file, left - n as u64))))
        },
    );
    Body::from_stream(stream)
}

#[derive(Deserialize)]
struct ShareQuery {
    source: String,
    format: Option<String>,
    /// Set to 1 after the person accepts the passwords-or-keys warning.
    allow_key_files: Option<String>,
}

async fn preview(
    State(s): State<DashboardState>,
    Query(q): Query<ShareQuery>,
) -> Result<Json<Value>> {
    let src: Value = serde_json::from_str(&q.source).map_err(|_| bad("Invalid share source."))?;
    let kind = src["kind"].as_str().unwrap_or("").to_owned();
    let format = q.format;
    tokio::task::spawn_blocking(move || match export(&s, &src, format.as_deref()) {
        Ok(mut exp) => Ok(Json(exp.info(&kind)?)),
        Err((StatusCode::BAD_REQUEST, Json(body))) => {
            let reason = body["error"]
                .as_str()
                .unwrap_or("This item cannot be shared.");
            Ok(Json(json!({
                "kind": kind,
                "blocked": reason,
                "limits": limits_json(),
            })))
        }
        Err(err) => Err(err),
    })
    .await
    .map_err(io)?
}


fn needs_key_confirm_json(files: &[String]) -> Value {
    json!({
        "needs_key_confirm": true,
        "key_files": files,
        "warning": key_warning(files),
        "error": key_warning(files),
    })
}

fn needs_key_confirm(files: &[String]) -> HttpResponse {
    (StatusCode::CONFLICT, Json(needs_key_confirm_json(files))).into_response()
}

async fn download(
    State(s): State<DashboardState>,
    Query(q): Query<ShareQuery>,
) -> Result<HttpResponse> {
    let src: Value = serde_json::from_str(&q.source).map_err(|_| bad("Invalid share source."))?;
    let format = q.format;
    let allowed = matches!(q.allow_key_files.as_deref(), Some("1" | "true"));
    let exp = tokio::task::spawn_blocking(move || export(&s, &src, format.as_deref()))
        .await
        .map_err(io)??;
    if !exp.key_files.is_empty() && !allowed {
        return Ok(needs_key_confirm(&exp.key_files));
    }
    let disp = disposition(&exp.name);
    let mut res = HttpResponse::new(stream_file(exp.file, exp.size));
    let headers = res.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    headers.insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_str(&disp).map_err(io)?,
    );
    headers.insert(
        header::CONTENT_LENGTH,
        HeaderValue::from_str(&exp.size.to_string()).map_err(io)?,
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'none'; sandbox"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(res)
}

#[derive(Deserialize)]
struct SaveBody {
    source: Value,
    format: Option<String>,
    name: Option<String>,
    session: Option<String>,
    #[serde(default)]
    allow_key_files: bool,
}

async fn save(
    State(s): State<DashboardState>,
    Json(body): Json<SaveBody>,
) -> Result<HttpResponse> {
    tokio::task::spawn_blocking(move || {
        let mut exp = export(&s, &body.source, body.format.as_deref())?;
        if !exp.key_files.is_empty() && !body.allow_key_files {
            return Ok(needs_key_confirm(&exp.key_files));
        }
        let desired = match body.name.as_deref().map(str::trim).filter(|x| !x.is_empty()) {
            Some(raw) if raw.contains('/') => {
                check(raw)?;
                raw.to_owned()
            }
            Some(raw) => {
                filename(raw)?;
                format!("saved/{raw}")
            }
            None => format!("saved/{}", exp.name),
        };
        let home = &s.kernel.config().home;
        let vfs = workspace(&s, body.session.as_deref(), true)?;
        let (saved_as, renamed, _) = save_unique(home, &vfs, &desired, &mut exp)?;
        Ok(Json(json!({
            "saved_as": saved_as,
            "renamed": renamed,
            "hidden_count": exp.hidden,
        })).into_response())
    })
    .await
    .map_err(io)?
}

async fn targets(State(s): State<DashboardState>) -> Result<Json<Value>> {
    tokio::task::spawn_blocking(move || {
        let home = &s.kernel.config().home;
        let agents = db(home, false, |rows| {
            Ok(rows
                .iter()
                .map(|r| {
                    json!({
                        "id": r.agent.id,
                        "name": r.agent.name,
                        "cloud": cloud(&r.agent),
                        "model_label": r.agent.lane(),
                    })
                })
                .collect::<Vec<_>>())
        })?;
        let phone_paired = s.companion.team().phone_token().is_some();
        let feed_on = s.companion.remote().port() != 0;
        Ok(Json(json!({
            "agents": agents,
            "team": {"enabled": true},
            "phone_paired": phone_paired,
            "feed_on": feed_on,
            "limits": limits_json(),
        })))
    })
    .await
    .map_err(io)?
}

enum TargetKind {
    Agent(String),
    Team,
    Device,
}

fn parse_target(v: &Value) -> Result<TargetKind> {
    if let Some(s) = v.as_str() {
        return match s {
            "team" => Ok(TargetKind::Team),
            "device" => Ok(TargetKind::Device),
            _ => Err(bad("Choose a valid destination.")),
        };
    }
    match v["kind"].as_str() {
        Some("team") => Ok(TargetKind::Team),
        Some("device") => Ok(TargetKind::Device),
        Some("agent") => {
            let id = v["id"]
                .as_str()
                .or_else(|| v["agent"].as_str())
                .filter(|x| !x.is_empty())
                .ok_or_else(|| bad("Choose an agent."))?;
            Ok(TargetKind::Agent(id.to_owned()))
        }
        _ => Err(bad("Choose a valid destination.")),
    }
}

fn agent_folder(name: &str) -> String {
    let clean = team::safe_name(name);
    if clean == "download.bin" || clean.is_empty() || tools::sensitive(&clean) {
        "agent".into()
    } else {
        clean
    }
}

#[derive(Deserialize)]
struct ReviewBody {
    source: Value,
    format: Option<String>,
    target: Value,
}

async fn review(
    State(s): State<DashboardState>,
    Json(body): Json<ReviewBody>,
) -> Result<Json<Value>> {
    tokio::task::spawn_blocking(move || {
        let target = parse_target(&body.target)?;
        let mut exp = export(&s, &body.source, body.format.as_deref())?;
        let preview = exp.text_preview()?;
        let home = &s.kernel.config().home;
        let mut warnings = Vec::new();
        let to = match target {
            TargetKind::Agent(id) => {
                if exp.size > AGENT {
                    return Err(bad("Sending to an agent accepts files up to 64 MiB."));
                }
                let agent = db(home, false, |rows| Ok(find(rows, &id)?.agent.clone()))?;
                let is_cloud = cloud(&agent);
                if is_cloud {
                    warnings.push(format!(
                        "{} uses an online model, so this content will be sent to that online AI service when the agent reads it.",
                        agent.name
                    ));
                    if let Some(ref src_agent) = exp.private {
                        warnings.push(format!(
                            "This came from {src_agent}, which keeps chats on this PC. Sending it to {} will let it leave this PC.",
                            agent.name
                        ));
                    }
                }
                json!({
                    "kind": "agent",
                    "id": agent.id,
                    "label": agent.name,
                    "cloud": is_cloud,
                    "model_label": agent.lane(),
                })
            }
            TargetKind::Team | TargetKind::Device => {
                let is_device = matches!(target, TargetKind::Device);
                if exp.size > TEAM {
                    return Err(bad("Team posts accept at most 8 MiB of files in total."));
                }
                warnings.push(
                    "Everyone paired with your Team chat can see this, including your phone and bots on other computers."
                        .to_owned(),
                );
                if is_device {
                    warnings.push(
                        "Your paired phone and other computers reach files through Team chat. The Mini phone app shows pictures and tells you to open other files on the PC."
                            .to_owned(),
                    );
                    if s.companion.remote().port() == 0 {
                        warnings.push(
                            "Remote Agent Feed is currently off. Turn it on in Team so paired devices can fetch this."
                                .to_owned(),
                        );
                    }
                }
                json!({
                    "kind": if is_device { "device" } else { "team" },
                    "label": if is_device { "Connected device (via Team chat)" } else { "Team chat" },
                })
            }
        };
        if exp.hidden > 0 {
            warnings.push(format!("Some private text was hidden ({}).", exp.hidden));
        }
        let outside = match &to {
            t if t["kind"] == "team" || t["kind"] == "device" => true,
            t => t["cloud"].as_bool().unwrap_or(false),
        };
        if outside {
            warnings.push(
                "That service's rules apply, and it could limit or ban your account."
                    .to_owned(),
            );
        }
        Ok(Json(json!({
            "key_files": exp.key_files,
            "key_warning": (!exp.key_files.is_empty()).then(|| key_warning(&exp.key_files)),
            "what": {
                "name": exp.name,
                "size": exp.size,
                "preview": preview,
                "hidden_count": exp.hidden,
            },
            "to": to,
            "warnings": warnings,
            "limits": limits_json(),
        })))
    })
    .await
    .map_err(io)?
}

#[derive(Deserialize)]
struct SendBody {
    source: Value,
    format: Option<String>,
    target: Value,
    request_id: Option<String>,
    #[serde(default)]
    confirm: bool,
    #[serde(default)]
    allow_key_files: bool,
    session: Option<String>,
}

fn send_fail(code: StatusCode, msg: &str) -> Error {
    (
        code,
        Json(json!({"error": msg, "state": "failed", "message": msg})),
    )
}

async fn send(
    State(s): State<DashboardState>,
    Json(body): Json<SendBody>,
) -> Result<HttpResponse> {
    tokio::task::spawn_blocking(move || {
        if !body.confirm {
            return Err(send_fail(
                StatusCode::BAD_REQUEST,
                "Confirm before sending.",
            ));
        }
        let req_id = body
            .request_id
            .as_deref()
            .map(str::trim)
            .filter(|x| !x.is_empty() && x.len() <= 512)
            .ok_or_else(|| send_fail(StatusCode::BAD_REQUEST, "Missing request_id."))?
            .to_owned();
        let target = parse_target(&body.target).map_err(|(c, e)| {
            send_fail(c, e.0["error"].as_str().unwrap_or("Choose a valid destination."))
        })?;
        let mut exp = export(&s, &body.source, body.format.as_deref()).map_err(|(c, e)| {
            send_fail(c, e.0["error"].as_str().unwrap_or("Could not prepare item."))
        })?;
        if !exp.key_files.is_empty() && !body.allow_key_files {
            return Ok(needs_key_confirm(&exp.key_files));
        }
        match target {
            TargetKind::Team | TargetKind::Device => {
                let is_device = matches!(target, TargetKind::Device);
                if exp.size > TEAM {
                    return Err(send_fail(
                        StatusCode::BAD_REQUEST,
                        "Team posts accept at most 8 MiB of files in total.",
                    ));
                }
                let mut data = Vec::with_capacity(exp.size as usize);
                exp.copy(&mut data).map_err(|(c, e)| {
                    send_fail(c, e.0["error"].as_str().unwrap_or("Could not read item."))
                })?;
                let res = s
                    .companion
                    .team()
                    .share(exp.name.clone(), &data, req_id)
                    .map_err(|code| {
                        let msg = if code == StatusCode::PAYLOAD_TOO_LARGE {
                            "Team posts accept at most 8 MiB of files in total."
                        } else {
                            "Could not send to Team chat."
                        };
                        send_fail(code, msg)
                    })?;
                let duplicate = res["duplicate"].as_bool().unwrap_or(false);
                let message = if duplicate {
                    format!("Already sent {} to Team chat.", exp.name)
                } else if is_device {
                    format!(
                        "Sent {} to Team chat for your paired phone and other devices.",
                        exp.name
                    )
                } else {
                    format!("Sent {} to Team chat.", exp.name)
                };
                Ok(Json(json!({
                    "state": "sent",
                    "message": message,
                    "duplicate": duplicate,
                    "message_id": res["message_id"],
                })).into_response())
            }
            TargetKind::Agent(target_id) => {
                if exp.size > AGENT {
                    return Err(send_fail(
                        StatusCode::BAD_REQUEST,
                        "Sending to an agent accepts files up to 64 MiB.",
                    ));
                }
                let home = &s.kernel.config().home;
                let key = format!("{:x}", Sha256::digest(req_id.as_bytes()));
                let existing = db(home, false, |rows| {
                    let rec = find(rows, &target_id)?;
                    Ok((rec.agent.name.clone(), rec.received.get(&key).cloned()))
                })?;
                if let (agent_name, Some(saved_as)) = existing {
                    return Ok(Json(json!({
                        "state": "sent",
                        "message": format!("Already sent to {agent_name} ({saved_as})."),
                        "duplicate": true,
                        "saved_as": saved_as,
                    })).into_response());
                }
                let agent_name = existing.0;
                let preview = exp.text_preview()?;
                let vfs = workspace(&s, body.session.as_deref(), true)?;
                let folder = agent_folder(&agent_name);
                let desired = format!("received/{folder}/{}", exp.name);
                let (saved_as, _, full_path) = save_unique(home, &vfs, &desired, &mut exp)?;
                let result = db(home, true, |rows| {
                    let rec = find(rows, &target_id)?;
                    if let Some(prev) = rec.received.get(&key).cloned() {
                        return Ok((prev, true));
                    }
                    rec.received.insert(key, saved_as.clone());
                    let mut note = format!(
                        "Shared file saved at `{saved_as}` ({} bytes).",
                        exp.size
                    );
                    if exp.hidden > 0 {
                        note.push_str(&format!(
                            " Some private text was hidden ({}).",
                            exp.hidden
                        ));
                    }
                    if let Some(ref p) = preview {
                        if !p.is_empty() {
                            note.push_str("\n\nPreview:\n");
                            note.push_str(p);
                        }
                    }
                    rec.messages.push(json!({
                        "role": "user",
                        "content": note,
                    }));
                    Ok((saved_as.clone(), false))
                });
                match result {
                    Ok((final_path, duplicate)) => {
                        if duplicate {
                            let _ = fs::remove_file(&full_path);
                        }
                        let message = if duplicate {
                            format!("Already sent to {agent_name} ({final_path}).")
                        } else {
                            format!("Sent to {agent_name} and saved at {final_path}.")
                        };
                        Ok(Json(json!({
                            "state": "sent",
                            "message": message,
                            "duplicate": duplicate,
                            "saved_as": final_path,
                        })).into_response())
                    }
                    Err(err) => {
                        let _ = fs::remove_file(&full_path);
                        Err(err)
                    }
                }
            }
        }
    })
    .await
    .map_err(io)?
}

async fn offers(State(s): State<DashboardState>) -> Result<Json<Value>> {
    tokio::task::spawn_blocking(move || {
        let mut items = offer_db(&s.kernel.config().home, false, |items| Ok(items.clone()))?;
        items.reverse();
        Ok(Json(json!({"offers": items})))
    })
    .await
    .map_err(io)?
}

async fn dismiss(
    State(s): State<DashboardState>,
    Path(id): Path<String>,
) -> Result<Json<Value>> {
    tokio::task::spawn_blocking(move || {
        offer_db(&s.kernel.config().home, true, |items| {
            let before = items.len();
            items.retain(|v| v["id"].as_str() != Some(id.as_str()));
            if items.len() == before {
                return Err(missing());
            }
            Ok(())
        })?;
        Ok(Json(json!({"ok": true, "id": id})))
    })
    .await
    .map_err(io)?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn offer_file_allowed_for_read_only_and_never_writes_workspace() {
        let tmp = tempfile::tempdir().unwrap();
        let s = crate::companion::team::tests::state(tmp.path()).await;
        let session = s.kernel.default_session();
        s.kernel
            .vfs_write(session, "notes/plan.txt", b"plan contents")
            .unwrap();

        let ro = Agent {
            name: "Reader".into(),
            tool_mode: "read-only".into(),
            ..Agent::default()
        };
        let off = Agent {
            name: "Off".into(),
            tool_mode: "off".into(),
            ..Agent::default()
        };
        assert_eq!(tools::allowed(&ro, "offer_file"), Some(false));
        assert_eq!(tools::allowed(&off, "offer_file"), None);

        // Create text offer via tool execution as a read-only agent
        let out = tools::execute(
            &s,
            session,
            "Reader",
            "offer_file",
            &json!({"text": "hello owner", "name": "draft.md", "note": "review me"}),
        &ro,
        )
        .await
        .unwrap();
        let parsed: Value = serde_json::from_str(&out).unwrap();
        let offer_id = parsed["id"].as_str().unwrap().to_owned();

        // Workspace only contains the original file — offer_file did not write to workspace
        let entries = s.kernel.vfs_list(session, ".").unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].path, "notes");

        // Offer appears in GET /api/share/offers and exports cleanly
        let list = offers(State(s.clone())).await.unwrap().0;
        assert_eq!(list["offers"].as_array().unwrap().len(), 1);
        assert_eq!(list["offers"][0]["id"], offer_id);

        let mut exp = export(&s, &json!({"kind": "offer", "id": offer_id}), Some("txt")).unwrap();
        assert_eq!(exp.name, "draft.txt");
        let mut buf = Vec::new();
        exp.copy(&mut buf).unwrap();
        assert_eq!(buf, b"hello owner");

        // Offer cannot point to a secret file or traversal
        assert!(tools::execute(
            &s,
            session,
            "Reader",
            "offer_file",
            &json!({"path": ".env"}),
        &ro,
        )
        .await
        .is_err());
        assert!(tools::execute(
            &s,
            session,
            "Reader",
            "offer_file",
            &json!({"path": "../outside.txt"}),
        &ro,
        )
        .await
        .is_err());

        // Dismiss removes it
        let _ = dismiss(State(s.clone()), Path(offer_id.clone()))
            .await
            .unwrap();
        let list = offers(State(s.clone())).await.unwrap().0;
        assert!(list["offers"].as_array().unwrap().is_empty());
        assert!(export(&s, &json!({"kind": "offer", "id": offer_id}), None).is_err());
    }

    #[tokio::test]
    async fn chat_export_redacts_secrets_and_reports_hidden_count() {
        let tmp = tempfile::tempdir().unwrap();
        let s = crate::companion::team::tests::state(tmp.path()).await;
        let home = &s.kernel.config().home;
        let secret_val = "sk-supersecret-value-99887766";
        crate::secrets::update(
            home,
            "api_key".into(),
            Some(("env".into(), "test".into(), "API_KEY".into(), secret_val.into())),
        )
        .unwrap();

        let (cloud_id, private_id) = db(home, true, |rows| {
            let mut cloud_rec = record(Agent {
                name: "Cloud Bot".into(),
                model: "reason-smart".into(),
                ..Agent::default()
            });
            cloud_rec.messages.push(json!({
                "role": "user",
                "content": format!("use {secret_val} and also {secret_val}")
            }));
            cloud_rec.messages.push(json!({
                "role": "assistant",
                "content": "```py\nprint('hi')\n```"
            }));
            let cid = cloud_rec.agent.id.clone();

            let mut priv_rec = record(Agent {
                name: "Local Private".into(),
                model: "local-private".into(),
                ..Agent::default()
            });
            priv_rec.messages.push(json!({
                "role": "assistant",
                "content": format!("private secret {secret_val}")
            }));
            let pid = priv_rec.agent.id.clone();

            rows.push(cloud_rec);
            rows.push(priv_rec);
            Ok((cid, pid))
        })
        .unwrap();

        // Agent message export redacts secret and reports hidden_count = 2
        let mut msg_exp = export(
            &s,
            &json!({"kind": "agent_message", "agent": cloud_id, "index": 0}),
            Some("md"),
        )
        .unwrap();
        assert_eq!(msg_exp.hidden, 2);
        let mut bytes = Vec::new();
        msg_exp.copy(&mut bytes).unwrap();
        let text = String::from_utf8(bytes).unwrap();
        assert!(!text.contains(secret_val));
        assert_eq!(text.matches("[REDACTED]").count(), 2);
        assert!(text.contains("Some private text was hidden (2)."));

        // Single fenced code block offers "code" format with .py extension
        let mut code_exp = export(
            &s,
            &json!({"kind": "agent_message", "agent": cloud_id, "index": 1}),
            Some("code"),
        )
        .unwrap();
        assert_eq!(code_exp.name, "message.py");
        assert!(code_exp.formats.contains(&"code"));
        let mut code_bytes = Vec::new();
        code_exp.copy(&mut code_bytes).unwrap();
        assert_eq!(String::from_utf8(code_bytes).unwrap(), "print('hi')\n");

        // Whole chat JSON export redacts secrets and adds note
        let mut chat_exp = export(
            &s,
            &json!({"kind": "agent_chat", "agent": cloud_id}),
            Some("json"),
        )
        .unwrap();
        assert_eq!(chat_exp.name, "chat.json");
        assert_eq!(chat_exp.hidden, 2);
        let mut json_bytes = Vec::new();
        chat_exp.copy(&mut json_bytes).unwrap();
        let parsed: Value = serde_json::from_slice(&json_bytes).unwrap();
        assert!(!parsed.to_string().contains(secret_val));
        assert!(parsed["note"]
            .as_str()
            .unwrap()
            .contains("Some private text was hidden"));

        // Local-private -> cloud send preview includes BOTH cloud warning and stronger local-private warning
        let preview_res = review(
            State(s.clone()),
            Json(ReviewBody {
                source: json!({"kind": "agent_message", "agent": private_id, "index": 0}),
                format: Some("md".into()),
                target: json!({"kind": "agent", "id": cloud_id}),
            }),
        )
        .await
        .unwrap()
        .0;
        let warnings: Vec<&str> = preview_res["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert!(
            warnings.iter().any(|w| w.contains("uses an online model")),
            "warnings: {warnings:?}"
        );
        assert!(
            warnings
                .iter()
                .any(|w| w.contains("keeps chats on this PC") && w.contains("leave this PC")),
            "warnings: {warnings:?}"
        );
        assert!(
            warnings
                .iter()
                .any(|w| w.contains("Some private text was hidden")),
            "warnings: {warnings:?}"
        );
    }

    #[tokio::test]
    async fn run_output_export_redacts_secrets() {
        let tmp = tempfile::tempdir().unwrap();
        let s = crate::companion::team::tests::state(tmp.path()).await;
        let home = &s.kernel.config().home;
        let secret_val = "ghp_runlogsecret1234567890";
        crate::secrets::update(
            home,
            "gh_token".into(),
            Some(("env".into(), "test".into(), "GH_TOKEN".into(), secret_val.into())),
        )
        .unwrap();

        let run_id = "run-secret-test";
        crate::companion::launch::record_test_run(
            &s.companion,
            run_id,
            &format!("line 1\ntoken={secret_val}\nline 2\n"),
        );

        let mut exp = export(&s, &json!({"kind": "run_output", "id": run_id}), None).unwrap();
        assert_eq!(exp.hidden, 1);
        let mut bytes = Vec::new();
        exp.copy(&mut bytes).unwrap();
        let text = String::from_utf8(bytes).unwrap();
        assert!(!text.contains(secret_val));
        assert!(text.contains("[REDACTED]"));
        assert!(text.contains("Some private text was hidden (1)."));
    }
}
