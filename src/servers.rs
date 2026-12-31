//! Server links: connect OSminiAI servers and PCs over the private Team link
//! (the Remote Agent Feed reached through Tailscale) and move files, folders,
//! syncs and backups between them. Transfers are chunked, resumable and
//! checked with SHA-256. No public ports are opened: the link listener is the
//! existing Team feed, and every link request needs this node's link key.
use crate::{companion::team, dashboard::DashboardState, OsMiniError as E, Result};
use axum::{
    body::Bytes,
    extract::{DefaultBodyLimit, Query, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use clap::Subcommand;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Seek, SeekFrom, Write},
    path::{Component, Path, PathBuf},
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};
use subtle::ConstantTimeEq;

const CHUNK: u64 = 4 * 1024 * 1024;
const MAX_FILE: u64 = 64 * 1024 * 1024 * 1024;
const PART_SUFFIX: &str = ".osmlink-part";

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn random_hex() -> String {
    let mut bytes = [0u8; 32];
    let _ = getrandom::fill(&mut bytes);
    hex::encode(bytes)
}

fn dir(home: &Path) -> PathBuf {
    home.join("servers")
}

fn write_private(path: &Path, data: &[u8]) -> Result<()> {
    if let Some(p) = path.parent() {
        fs::create_dir_all(p)?;
    }
    let tmp = path.with_extension("tmp-write");
    fs::write(&tmp, data)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600))?;
    }
    fs::rename(&tmp, path)?;
    Ok(())
}

fn read_json(path: &Path) -> Value {
    fs::read(path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(Value::Null)
}

// ---------------------------------------------------------------- identity
#[derive(Serialize, Deserialize, Clone, Default)]
struct Node {
    id: String,
    name: String,
    role: String,
    link_key: String,
    #[serde(default)]
    roots: BTreeMap<String, String>,
    #[serde(default)]
    allow_control: bool,
    #[serde(default)]
    allow_render: bool,
}

fn local_has_blender(home: &Path) -> bool {
    crate::adapters::discover_blender_for_home(home).is_some()
}

pub(crate) fn local_has_gpu() -> bool {
    if std::env::var("OSMINIAI_NO_GPU").as_deref() == Ok("1") {
        return false;
    }
    #[cfg(target_os = "linux")]
    {
        Path::new("/dev/nvidia0").exists() || fs::read_dir("/dev/dri").into_iter().flatten().flatten()
            .any(|e| e.file_name().to_string_lossy().starts_with("renderD"))
    }
    #[cfg(not(target_os = "linux"))]
    { true }
}

fn node_path(home: &Path) -> PathBuf {
    dir(home).join("node.json")
}

/// Load this node's identity, creating the link key on first use.
fn node(home: &Path) -> Result<Node> {
    let mut n: Node = fs::read(node_path(home)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let mut changed = false;
    if n.link_key.len() < 32 {
        // A container host can hand the key in through a private variable.
        n.link_key = std::env::var("OSMINIAI_SERVER_LINK_KEY").ok().filter(|k| k.len() >= 16).unwrap_or_else(random_hex);
        changed = true;
    }
    if n.id.is_empty() {
        n.id = random_hex()[..12].to_string();
        changed = true;
    }
    if n.name.is_empty() {
        n.name = hostname();
        changed = true;
    }
    if n.role.is_empty() {
        n.role = "pc".into();
        changed = true;
    }
    if changed {
        write_private(&node_path(home), serde_json::to_string_pretty(&n).unwrap().as_bytes())?;
    }
    Ok(n)
}

fn save_node(home: &Path, n: &Node) -> Result<()> {
    write_private(&node_path(home), serde_json::to_string_pretty(n).unwrap().as_bytes())
}

fn hostname() -> String {
    std::env::var("COMPUTERNAME").ok()
        .or_else(|| fs::read_to_string("/etc/hostname").ok().map(|s| s.trim().to_string()))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "this-computer".into())
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub(crate) struct Peer {
    name: String,
    url: String,
    key: String,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    node_id: String,
    #[serde(default)]
    added: u64,
}

fn peers_path(home: &Path) -> PathBuf {
    dir(home).join("peers.json")
}

fn peers(home: &Path) -> Vec<Peer> {
    fs::read(peers_path(home)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

pub(crate) fn peers_empty(home: &Path) -> bool {
    peers(home).is_empty()
}

fn save_peers(home: &Path, p: &[Peer]) -> Result<()> {
    write_private(&peers_path(home), serde_json::to_string_pretty(p).unwrap().as_bytes())
}

fn peer(home: &Path, name: &str) -> Result<Peer> {
    peers(home).into_iter().find(|p| p.name.eq_ignore_ascii_case(name))
        .ok_or_else(|| E::msg(format!("No connected server named '{name}'. Run 'osminiai servers list' to see them.")))
}

// ---------------------------------------------------------------- paths
fn roots(home: &Path, n: &Node) -> BTreeMap<String, PathBuf> {
    let mut r = BTreeMap::new();
    r.insert("home".to_string(), home.to_path_buf());
    for (k, v) in &n.roots {
        r.insert(k.clone(), PathBuf::from(v));
    }
    r
}

fn sensitive(rel: &str) -> bool {
    let lower = rel.to_ascii_lowercase();
    lower == "servers/node.json" || lower == "servers/peers.json" || lower.starts_with("servers/link-code")
        || lower.split('/').any(|p| p == ".env" || p.starts_with(".env.") || p == "connection.json" || p == "team-client")
        || lower.starts_with("tailnet/")
}

/// Resolve "root:relative/path" (root defaults to home) inside an allowed root.
fn resolve(home: &Path, n: &Node, spec: &str, write: bool) -> std::result::Result<PathBuf, String> {
    let (root, rel) = match spec.split_once(':') {
        Some((r, p)) if !r.contains('/') && !r.contains('\\') && !(cfg!(windows) && r.len() == 1) => (r.to_string(), p.to_string()),
        _ => ("home".to_string(), spec.to_string()),
    };
    let base = roots(home, n).get(&root).cloned().ok_or_else(|| format!("Unknown folder name '{root}'."))?;
    let rel = rel.trim_start_matches(['/', '\\']);
    let p = Path::new(rel);
    for c in p.components() {
        match c {
            Component::Normal(s) => {
                let s = s.to_string_lossy();
                if s.ends_with(PART_SUFFIX) || s.contains(".osmlink-") {
                    return Err("That name is reserved for transfers.".into());
                }
            }
            Component::CurDir => {}
            _ => return Err("Use a path inside the shared folder, without '..'.".into()),
        }
    }
    if write && sensitive(rel) {
        return Err("Link keys, saved connections and settings with secrets cannot be written over the link.".into());
    }
    let full = base.join(p);
    // Refuse symlinks anywhere on the way.
    let mut cur = base.clone();
    for c in p.components() {
        if let Component::Normal(s) = c {
            cur.push(s);
            if let Ok(m) = fs::symlink_metadata(&cur) {
                if m.file_type().is_symlink() {
                    return Err("Links (symlinks) are not transferred.".into());
                }
            }
        }
    }
    Ok(full)
}

/// Open a file for reading, sharing it with other programs on Windows (a running
/// OSminiAI may hold its own files open) and retrying briefly if it is locked.
fn open_shared(path: &Path) -> std::io::Result<fs::File> {
    let mut last = None;
    for attempt in 0..10 {
        let mut o = fs::OpenOptions::new();
        o.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            o.share_mode(0x1 | 0x2 | 0x4); // FILE_SHARE_READ | WRITE | DELETE
        }
        match o.open(path) {
            Ok(f) => return Ok(f),
            Err(e) => {
                let locked = cfg!(windows) && matches!(e.raw_os_error(), Some(32) | Some(33));
                if !locked {
                    return Err(e);
                }
                last = Some(e);
                std::thread::sleep(std::time::Duration::from_millis(100 * (attempt + 1)));
            }
        }
    }
    Err(last.unwrap_or_else(|| std::io::Error::other("could not open file")))
}

fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut f = open_shared(path)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex::encode(h.finalize()))
}

fn sha256_prefix(path: &Path, len: u64) -> std::io::Result<String> {
    let mut f = open_shared(path)?;
    let mut h = Sha256::new();
    let mut left = len;
    let mut buf = vec![0u8; 1 << 20];
    while left > 0 {
        let want = left.min(buf.len() as u64) as usize;
        let n = f.read(&mut buf[..want])?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
        left -= n as u64;
    }
    Ok(hex::encode(h.finalize()))
}

fn part_path(dest: &Path) -> PathBuf {
    let name = dest.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    dest.with_file_name(format!(".{name}{PART_SUFFIX}"))
}
fn meta_path(dest: &Path) -> PathBuf {
    let name = dest.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    dest.with_file_name(format!(".{name}.osmlink-meta"))
}

fn walk(base: &Path, out: &mut Vec<Value>, prefix: &str, hashes: bool) -> std::io::Result<()> {
    let mut entries: Vec<_> = fs::read_dir(base)?.filter_map(|e| e.ok()).collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let name = e.file_name().to_string_lossy().to_string();
        if name.ends_with(PART_SUFFIX) || name.contains(".osmlink-") {
            continue;
        }
        // Runtime lock files (for example team/history.lock, team/owner.lock) are held
        // open and byte-range locked by the running OSminiAI. On Windows reading them
        // fails with "locked a portion of the file" (os error 33). They hold no user
        // data, so transfers, sync and backups skip them.
        if name.ends_with(".lock") {
            continue;
        }
        let meta = fs::symlink_metadata(e.path())?;
        if meta.file_type().is_symlink() {
            continue;
        }
        let rel = if prefix.is_empty() { name.clone() } else { format!("{prefix}/{name}") };
        if meta.is_dir() {
            out.push(json!({"path": rel, "dir": true}));
            walk(&e.path(), out, &rel, hashes)?;
        } else if meta.is_file() {
            let mtime = meta.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(0);
            let mut v = json!({"path": rel, "dir": false, "size": meta.len(), "mtime": mtime});
            if hashes {
                v["sha256"] = json!(sha256_file(&e.path())?);
            }
            out.push(v);
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- HTTP server side
fn err(code: StatusCode, msg: impl Into<String>) -> Response {
    (code, Json(json!({"ok": false, "error": msg.into()}))).into_response()
}

fn link_auth(home: &Path, headers: &HeaderMap) -> bool {
    let Ok(n) = node(home) else { return false };
    let given = headers.get(header::AUTHORIZATION).and_then(|h| h.to_str().ok()).and_then(|h| h.strip_prefix("Bearer "));
    given.is_some_and(|g| g.len() == n.link_key.len() && bool::from(g.as_bytes().ct_eq(n.link_key.as_bytes())))
}

type Q = Query<BTreeMap<String, String>>;

fn home_of(s: &DashboardState) -> PathBuf {
    s.kernel.config().home.clone()
}

async fn link_info(State(s): State<DashboardState>, headers: HeaderMap) -> Response {
    let home = home_of(&s);
    if !link_auth(&home, &headers) {
        return err(StatusCode::UNAUTHORIZED, "link key missing or wrong");
    }
    let n = node(&home).unwrap_or_default();
    let mut r: Vec<String> = roots(&home, &n).keys().cloned().collect();
    r.sort();
    Json(json!({"ok": true, "id": n.id, "name": n.name, "role": n.role, "version": env!("CARGO_PKG_VERSION"),
        "os": std::env::consts::OS, "arch": std::env::consts::ARCH, "roots": r,
        "features": ["transfer", "resume", "sha256", "sync", "backup", "control", "render"],
        "allow_render": n.allow_render, "has_blender": local_has_blender(&home), "has_gpu": local_has_gpu(),
        "allow_control": n.allow_control, "container": std::env::var_os("OSMINIAI_CONTAINER").is_some()})).into_response()
}

async fn link_list(State(s): State<DashboardState>, headers: HeaderMap, Query(q): Q) -> Response {
    let home = home_of(&s);
    if !link_auth(&home, &headers) {
        return err(StatusCode::UNAUTHORIZED, "link key missing or wrong");
    }
    let n = node(&home).unwrap_or_default();
    let spec = q.get("path").cloned().unwrap_or_default();
    let hashes = q.get("hashes").map(|v| v == "1").unwrap_or(false);
    let res = (|| -> std::result::Result<Value, String> {
        let p = resolve(&home, &n, &spec, false)?;
        let meta = fs::symlink_metadata(&p).map_err(|_| "That file or folder does not exist.".to_string())?;
        if meta.is_file() {
            let mut v = json!({"ok": true, "kind": "file", "size": meta.len(), "entries": []});
            if hashes {
                v["sha256"] = json!(sha256_file(&p).map_err(|e| e.to_string())?);
            }
            return Ok(v);
        }
        let mut out = Vec::new();
        walk(&p, &mut out, "", hashes).map_err(|e| e.to_string())?;
        Ok(json!({"ok": true, "kind": "dir", "entries": out}))
    })();
    match res {
        Ok(v) => Json(v).into_response(),
        Err(e) => err(StatusCode::BAD_REQUEST, e),
    }
}

async fn link_offset(State(s): State<DashboardState>, headers: HeaderMap, Query(q): Q) -> Response {
    let home = home_of(&s);
    if !link_auth(&home, &headers) {
        return err(StatusCode::UNAUTHORIZED, "link key missing or wrong");
    }
    let n = node(&home).unwrap_or_default();
    let spec = q.get("path").cloned().unwrap_or_default();
    let sha = q.get("sha256").cloned().unwrap_or_default();
    let res = (|| -> std::result::Result<Value, String> {
        let dest = resolve(&home, &n, &spec, true)?;
        let part = part_path(&dest);
        let meta = read_json(&meta_path(&dest));
        let mut offset = 0;
        if meta["sha256"].as_str() == Some(sha.as_str()) && !sha.is_empty() {
            offset = fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
        }
        let prefix = if offset > 0 { sha256_prefix(&part, offset).unwrap_or_default() } else { String::new() };
        let exists = fs::metadata(&dest).ok().filter(|m| m.is_file()).map(|m| json!({"size": m.len(), "sha256": sha256_file(&dest).unwrap_or_default()}));
        Ok(json!({"ok": true, "offset": offset, "prefix_sha256": prefix, "existing": exists}))
    })();
    match res {
        Ok(v) => Json(v).into_response(),
        Err(e) => err(StatusCode::BAD_REQUEST, e),
    }
}

async fn link_put(State(s): State<DashboardState>, headers: HeaderMap, Query(q): Q, body: Bytes) -> Response {
    let home = home_of(&s);
    if !link_auth(&home, &headers) {
        return err(StatusCode::UNAUTHORIZED, "link key missing or wrong");
    }
    let n = node(&home).unwrap_or_default();
    let spec = q.get("path").cloned().unwrap_or_default();
    let sha = q.get("sha256").cloned().unwrap_or_default();
    let offset: u64 = q.get("offset").and_then(|v| v.parse().ok()).unwrap_or(0);
    let size: u64 = q.get("size").and_then(|v| v.parse().ok()).unwrap_or(0);
    if sha.len() != 64 || size > MAX_FILE {
        return err(StatusCode::BAD_REQUEST, "bad checksum or size");
    }
    let res = (|| -> std::result::Result<Value, String> {
        let dest = resolve(&home, &n, &spec, true)?;
        if let Some(p) = dest.parent() {
            fs::create_dir_all(p).map_err(|e| e.to_string())?;
        }
        let part = part_path(&dest);
        let meta = read_json(&meta_path(&dest));
        let same = meta["sha256"].as_str() == Some(sha.as_str());
        // Offset 0 always starts the file again (the sender restarts when the saved bytes do not match).
        let same = same && offset != 0;
        let have = if same { fs::metadata(&part).map(|m| m.len()).unwrap_or(0) } else { 0 };
        if offset != have {
            return Ok(json!({"ok": false, "offset": have, "error": "offset mismatch"}));
        }
        if have + body.len() as u64 > size {
            return Err("more data than the announced size".into());
        }
        let mut f = fs::OpenOptions::new().create(true).write(true).truncate(!same).open(&part).map_err(|e| e.to_string())?;
        f.seek(SeekFrom::Start(have)).map_err(|e| e.to_string())?;
        f.write_all(&body).map_err(|e| e.to_string())?;
        f.sync_data().ok();
        write_private(&meta_path(&dest), json!({"sha256": sha, "size": size}).to_string().as_bytes()).map_err(|e| e.to_string())?;
        Ok(json!({"ok": true, "offset": have + body.len() as u64}))
    })();
    match res {
        Ok(v) if v["ok"] == false => (StatusCode::CONFLICT, Json(v)).into_response(),
        Ok(v) => Json(v).into_response(),
        Err(e) => err(StatusCode::BAD_REQUEST, e),
    }
}

async fn link_finish(State(s): State<DashboardState>, headers: HeaderMap, Json(b): Json<Value>) -> Response {
    let home = home_of(&s);
    if !link_auth(&home, &headers) {
        return err(StatusCode::UNAUTHORIZED, "link key missing or wrong");
    }
    let n = node(&home).unwrap_or_default();
    let spec = b["path"].as_str().unwrap_or("").to_string();
    let sha = b["sha256"].as_str().unwrap_or("").to_string();
    let size = b["size"].as_u64().unwrap_or(0);
    let res = (|| -> std::result::Result<Value, String> {
        let dest = resolve(&home, &n, &spec, true)?;
        let part = part_path(&dest);
        if size == 0 && !part.exists() {
            if let Some(p) = dest.parent() {
                fs::create_dir_all(p).map_err(|e| e.to_string())?;
            }
            fs::write(&part, b"").map_err(|e| e.to_string())?;
            write_private(&meta_path(&dest), json!({"sha256": sha, "size": 0}).to_string().as_bytes()).ok();
        }
        let len = fs::metadata(&part).map(|m| m.len()).map_err(|_| "nothing was received for this file".to_string())?;
        if len != size {
            return Err(format!("incomplete: {len} of {size} bytes"));
        }
        let got = sha256_file(&part).map_err(|e| e.to_string())?;
        if got != sha {
            let _ = fs::remove_file(&part);
            let _ = fs::remove_file(meta_path(&dest));
            return Err("checksum mismatch: the received file was damaged, send it again".into());
        }
        fs::rename(&part, &dest).map_err(|e| e.to_string())?;
        let _ = fs::remove_file(meta_path(&dest));
        if let Some(m) = b["mtime"].as_u64() {
            let _ = fs::File::options().write(true).open(&dest).and_then(|f| f.set_modified(UNIX_EPOCH + std::time::Duration::from_secs(m)));
        }
        Ok(json!({"ok": true, "sha256": got, "size": len, "verified": true}))
    })();
    match res {
        Ok(v) => Json(v).into_response(),
        Err(e) => err(StatusCode::BAD_REQUEST, e),
    }
}

async fn link_get(State(s): State<DashboardState>, headers: HeaderMap, Query(q): Q) -> Response {
    let home = home_of(&s);
    if !link_auth(&home, &headers) {
        return err(StatusCode::UNAUTHORIZED, "link key missing or wrong");
    }
    let n = node(&home).unwrap_or_default();
    let spec = q.get("path").cloned().unwrap_or_default();
    let offset: u64 = q.get("offset").and_then(|v| v.parse().ok()).unwrap_or(0);
    let len: u64 = q.get("len").and_then(|v| v.parse().ok()).unwrap_or(CHUNK).min(CHUNK * 2);
    let res = (|| -> std::result::Result<(Vec<u8>, u64, String), String> {
        let p = resolve(&home, &n, &spec, false)?;
        let mut f = open_shared(&p).map_err(|e| if e.kind() == std::io::ErrorKind::NotFound { "That file does not exist.".to_string() } else { e.to_string() })?;
        let size = f.metadata().map_err(|e| e.to_string())?.len();
        if offset > size {
            return Err("offset past end of file".into());
        }
        f.seek(SeekFrom::Start(offset)).map_err(|e| e.to_string())?;
        let mut buf = vec![0u8; len.min(size - offset) as usize];
        f.read_exact(&mut buf).map_err(|e| e.to_string())?;
        Ok((buf, size, sha256_file(&p).map_err(|e| e.to_string())?))
    })();
    match res {
        Ok((buf, size, sha)) => ([(header::CONTENT_TYPE, "application/octet-stream".to_string()),
            (header::HeaderName::from_static("x-osminiai-size"), size.to_string()),
            (header::HeaderName::from_static("x-osminiai-sha256"), sha)], buf).into_response(),
        Err(e) => err(StatusCode::BAD_REQUEST, e),
    }
}

async fn link_mkdir(State(s): State<DashboardState>, headers: HeaderMap, Json(b): Json<Value>) -> Response {
    let home = home_of(&s);
    if !link_auth(&home, &headers) {
        return err(StatusCode::UNAUTHORIZED, "link key missing or wrong");
    }
    let n = node(&home).unwrap_or_default();
    match resolve(&home, &n, b["path"].as_str().unwrap_or(""), true).and_then(|p| fs::create_dir_all(p).map_err(|e| e.to_string())) {
        Ok(()) => Json(json!({"ok": true})).into_response(),
        Err(e) => err(StatusCode::BAD_REQUEST, e),
    }
}

fn control_dir() -> Option<PathBuf> {
    std::env::var_os("OSMINIAI_SERVER_CONTROL_DIR").map(PathBuf::from)
}

async fn link_control(State(s): State<DashboardState>, headers: HeaderMap, Json(b): Json<Value>) -> Response {
    let home = home_of(&s);
    if !link_auth(&home, &headers) {
        return err(StatusCode::UNAUTHORIZED, "link key missing or wrong");
    }
    let n = node(&home).unwrap_or_default();
    let action = b["action"].as_str().unwrap_or("status").to_string();
    let status = || {
        let sup = control_dir().map(|d| read_json(&d.join("status.json"))).unwrap_or(Value::Null);
        let feed = s.companion.remote().port();
        json!({"ok": true, "name": n.name, "role": n.role, "version": env!("CARGO_PKG_VERSION"),
            "team_feed_port": feed, "supervisor": sup, "allow_control": n.allow_control,
            "allow_render": n.allow_render, "has_blender": local_has_blender(&home), "has_gpu": local_has_gpu()})
    };
    if action == "status" {
        return Json(status()).into_response();
    }
    if action == "logs" {
        let Some(d) = control_dir() else { return err(StatusCode::BAD_REQUEST, "This computer is not run by the container supervisor.") };
        let mut out = serde_json::Map::new();
        if let Ok(rd) = fs::read_dir(d.join("logs")) {
            for e in rd.filter_map(|e| e.ok()) {
                let text = fs::read_to_string(e.path()).unwrap_or_default();
                let tail: Vec<&str> = text.lines().rev().take(40).collect();
                out.insert(e.file_name().to_string_lossy().to_string(), json!(tail.into_iter().rev().collect::<Vec<_>>().join("\n")));
            }
        }
        return Json(json!({"ok": true, "logs": out})).into_response();
    }
    if !matches!(action.as_str(), "restart" | "restart-agents" | "restart-router" | "restart-worker") {
        return err(StatusCode::BAD_REQUEST, "Unknown action. Use status, logs, restart, restart-agents, restart-router or restart-worker.");
    }
    if !n.allow_control {
        return err(StatusCode::FORBIDDEN, "Remote restart is turned off on that computer (osminiai servers allow-control on).");
    }
    let Some(d) = control_dir() else { return err(StatusCode::BAD_REQUEST, "This computer is not run by the container supervisor.") };
    let id = random_hex()[..10].to_string();
    match write_private(&d.join("request.json"), json!({"id": id, "action": action, "at": now()}).to_string().as_bytes()) {
        Ok(()) => Json(json!({"ok": true, "requested": action, "id": id})).into_response(),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

fn set_render(home: &Path, state: &str) -> Result<Value> {
    let mut n = node(home)?;
    n.allow_render = match state {
        "on" => true,
        "off" => false,
        _ => return Err(E::msg("Choose on or off.")),
    };
    save_node(home, &n)?;
    Ok(json!({"ok": true, "allow_render": n.allow_render}))
}

const RENDER_FIELDS: &[&str] = &[
    "scene", "output", "engine", "device", "animation",
    "frame", "frame_start", "frame_end", "timeout_ms",
];

fn render_path(name: &str) -> Result<&str> {
    if name.contains([':', '\\', '\0']) || name.split('/').any(|p| {
        p.is_empty() || p == ".." || p.ends_with(['.', ' '])
    }) {
        return Err(E::msg("Use relative render paths without '..'."));
    }
    Ok(name)
}

pub(crate) fn is_render_frame(output: &str, name: &str) -> bool {
    name.strip_prefix(output).and_then(|s| s.strip_suffix(".png"))
        .is_some_and(|frame| frame.len() >= 4 && frame.bytes().all(|c| c.is_ascii_digit()))
}

fn render_timeout(args: &Value) -> u64 {
    args["timeout_ms"].as_u64().unwrap_or(300_000).clamp(1, 1_800_000)
}

async fn link_render(State(s): State<DashboardState>, headers: HeaderMap, Json(b): Json<Value>) -> Response {
    let home = home_of(&s);
    if !link_auth(&home, &headers) {
        return err(StatusCode::UNAUTHORIZED, "link key missing or wrong");
    }
    let n = node(&home).unwrap_or_default();
    if !n.allow_render {
        return err(StatusCode::FORBIDDEN, "Remote rendering is turned off on this computer. Run 'osminiai servers allow-render on' on it to allow render jobs.");
    }
    let id = b["job_id"].as_str().unwrap_or_default();
    if !(1..=64).contains(&id.len()) || !id.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_')) {
        return err(StatusCode::BAD_REQUEST, "Invalid render job ID.");
    }
    let job = match resolve(&home, &n, &format!("received/render-jobs/{id}"), true) {
        Ok(path) => path,
        Err(msg) => return err(StatusCode::BAD_REQUEST, msg),
    };
    match execute_render(&home, &job, &b, &n.name, true).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => err(StatusCode::BAD_REQUEST, e.to_string()),
    }
}

fn inside_job(job: &Path, path: &Path) -> bool {
    let Ok(job) = fs::canonicalize(job) else { return false };
    let Ok(real) = fs::canonicalize(path) else { return false };
    real.starts_with(&job)
}

async fn execute_render(home: &Path, job: &Path, b: &Value, peer: &str, linked: bool) -> Result<Value> {
    use crate::adapters::blender;
    let tool = b["tool"].as_str().unwrap_or_default();
    let allowed_tool = tool == "headless_blender_render" || (!linked && tool == "headless_blender_python");
    if !allowed_tool
        || b.as_object().into_iter().flat_map(|m| m.keys()).any(|k| {
            !matches!(k.as_str(), "job_id" | "tool") && !RENDER_FIELDS.contains(&k.as_str())
                && !( !linked && k == "script" )
        }) {
        return Err(E::msg("Only rendering a .blend file is allowed over the link. Scripts and extra Blender arguments are not accepted."));
    }
    let path = |key: &str| b.get(key).map(|v| render_path(v.as_str().unwrap_or_default())).transpose();
    let scene_name = path("scene")?;
    if tool == "headless_blender_render" && scene_name.is_none() {
        return Err(E::msg("Missing scene."));
    }
    if let Some(name) = scene_name {
        if !name.to_ascii_lowercase().ends_with(".blend") {
            return Err(E::msg("The scene must be a .blend file."));
        }
    }
    let output = path("output")?.unwrap_or("render.png");
    let binary = crate::adapters::discover_blender_for_home(home)
        .ok_or_else(|| E::msg(crate::tool_detect::unavailable_for("blender")
            .unwrap_or_else(|| "Blender is not installed on this computer.".into())))?;
    let job = fs::canonicalize(job)?;
    let checked = |rel: &str| -> Result<PathBuf> {
        let p = resolve(&job, &Node::default(), rel, true).map_err(E::msg)?;
        if p.exists() && !inside_job(&job, &p) {
            return Err(E::msg("Render files must stay inside the job folder."));
        }
        Ok(p)
    };
    let in_dir = checked("in")?;
    let scene = if let Some(scene_name) = scene_name {
        let scene = checked(&format!("in/{scene_name}"))?;
        if !scene.is_file() || !inside_job(&job, &scene) {
            return Err(E::msg(format!("Missing render input: {scene_name}")));
        }
        Some(scene)
    } else {
        None
    };
    let dest = checked(&format!("in/{output}"))?;
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
        if !inside_job(&job, parent) {
            return Err(E::msg("Render files must stay inside the job folder."));
        }
    }
    let opts = blender::BlenderRenderOpts::from_args(b)?;
    let bootstrap = checked("bootstrap.py")?;
    fs::write(&bootstrap, remote_bootstrap(&opts, &in_dir))?;
    let mut cmd_args = vec!["--disable-autoexec".to_string()];
    if tool == "headless_blender_render" {
        let scene = scene.as_deref().ok_or_else(|| E::msg("Missing scene."))?;
        cmd_args.extend(blender::render_args_with(scene, &dest, &opts, Some(&bootstrap)));
    } else {
        let script_name = b.get("script").and_then(|v| v.as_str()).ok_or_else(|| E::msg("Missing script."))?;
        let script_name = render_path(script_name)?;
        let script = checked(&format!("in/{script_name}"))?;
        if !script.is_file() {
            return Err(E::msg("Missing script."));
        }
        cmd_args.extend(blender::python_args(scene.as_deref(), &script, &[]));
    }
    let started = std::time::Instant::now();
    let exec = crate::adapters::spawn_adapter(&binary, &cmd_args, &in_dir, render_timeout(b), 65536, 65536).await?;
    let mut outputs = vec![output.to_string()];
    let prefix = dest.file_name().unwrap().to_string_lossy().to_string();
    if let Some(parent) = dest.parent() {
        for entry in fs::read_dir(parent)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if is_render_frame(&prefix, name) {
                outputs.push(format!("{output}{}", &name[prefix.len()..]));
            }
        }
    }
    outputs.sort();
    outputs.dedup();
    let mut saved = Vec::new();
    for name in outputs {
        let src = checked(&format!("in/{name}"))?;
        let meta = fs::symlink_metadata(&src).ok();
        if !meta.as_ref().is_some_and(|m| m.is_file()) || !inside_job(&job, &src) {
            continue;
        }
        let dst = checked(&format!("out/{name}"))?;
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent)?;
            if !inside_job(&job, parent) {
                return Err(E::msg("Render files must stay inside the job folder."));
            }
        }
        fs::copy(&src, &dst)?;
        if !inside_job(&job, &dst) {
            let _ = fs::remove_file(&dst);
            return Err(E::msg("Render files must stay inside the job folder."));
        }
        saved.push(name);
    }
    Ok(json!({"ok": exec.status == 0, "status": exec.status, "stdout": exec.stdout, "stderr": exec.stderr,
        "outputs": saved, "duration_ms": started.elapsed().as_millis(), "peer": peer,
        "args": cmd_args}))
}

fn remote_bootstrap(opts: &crate::adapters::blender::BlenderRenderOpts, in_dir: &Path) -> String {
    let mut script = crate::adapters::blender::bootstrap_script(opts);
    let folder = in_dir.display().to_string();
    script.push_str(&format!(
        r#"
import os
_job = os.path.realpath({folder:?})
def _keep(path):
    if not path:
        return path
    real = os.path.realpath(bpy.path.abspath(path))
    if real == _job or real.startswith(_job + os.sep):
        return path
    return os.path.join(_job, os.path.basename(real) or "output")
for _scene in bpy.data.scenes:
    _scene.render.filepath = _keep(_scene.render.filepath)
    _trees = []
    tree = getattr(_scene, "node_tree", None)
    if tree is not None:
        _trees.append(tree)
    group = getattr(_scene, "compositing_node_group", None)
    if group is not None:
        _trees.append(group)
    _seen = set()
    while _trees:
        tree = _trees.pop()
        if id(tree) in _seen:
            continue
        _seen.add(id(tree))
        for _node in tree.nodes:
            if getattr(_node, "bl_idname", "") == "CompositorNodeOutputFile":
                if hasattr(_node, "base_path"):
                    _node.base_path = _keep(_node.base_path)
                directory = getattr(_node, "directory", None)
                if directory:
                    _node.directory = _keep(directory)
            nested = getattr(_node, "node_tree", None)
            if nested is not None:
                _trees.append(nested)
for _obj in bpy.data.objects:
    for _mod in getattr(_obj, "modifiers", []):
        _cache = getattr(_mod, "point_cache", None)
        if _cache is not None and getattr(_cache, "filepath", None):
            _cache.filepath = _keep(_cache.filepath)
        if getattr(_mod, "filepath", None):
            try:
                _mod.filepath = _keep(_mod.filepath)
            except Exception:
                pass
for _cache in getattr(bpy.data, "cache_files", []):
    if getattr(_cache, "filepath", None):
        _cache.filepath = _keep(_cache.filepath)
"#
    ));
    script
}

fn link_routes() -> Router<DashboardState> {
    Router::new()
        .route("/api/servers/link/info", get(link_info))
        .route("/api/servers/link/list", get(link_list))
        .route("/api/servers/link/offset", get(link_offset))
        .route("/api/servers/link/get", get(link_get))
        .route("/api/servers/link/put", axum::routing::put(link_put).layer(DefaultBodyLimit::max(16 * 1024 * 1024)))
        .route("/api/servers/link/finish", post(link_finish))
        .route("/api/servers/link/mkdir", post(link_mkdir))
        .route("/api/servers/link/control", post(link_control))
        .route("/api/servers/link/render", post(link_render))
}

/// Routes on the Team feed listener (reached over Tailscale). The caller checks
/// the link key; the feed's own token check is skipped for these paths only.
pub(crate) fn link_routes_for_feed() -> Router<DashboardState> {
    link_routes()
}



// ---------------------------------------------------------------- client side
struct Client {
    url: String,
    key: String,
    http: reqwest::blocking::Client,
}

#[derive(Default, Clone)]
pub struct TransferOpts {
    pub stop_after: Option<u64>,
    pub quiet: bool,
    pub skip_same: bool,
}

#[derive(Default, Debug, Clone, Serialize)]
pub struct TransferReport {
    pub files: u64,
    pub bytes: u64,
    pub resumed_bytes: u64,
    pub skipped: u64,
    pub verified: bool,
}

fn progress(opts: &TransferOpts, msg: &str) {
    if !opts.quiet {
        eprintln!("{msg}");
    }
}

fn human(b: u64) -> String {
    if b >= 1 << 30 { format!("{:.1} GB", b as f64 / (1u64 << 30) as f64) }
    else if b >= 1 << 20 { format!("{:.1} MB", b as f64 / (1u64 << 20) as f64) }
    else if b >= 1 << 10 { format!("{:.1} KB", b as f64 / 1024.0) }
    else { format!("{b} B") }
}

impl Client {
    fn new(p: &Peer) -> Result<Self> {
        let http = reqwest::blocking::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(std::time::Duration::from_secs(300))
            .build()
            .map_err(|e| E::msg(e.to_string()))?;
        Ok(Self { url: p.url.trim_end_matches('/').to_string(), key: p.key.clone(), http })
    }
    fn url(&self, path: &str, q: &[(&str, String)]) -> String {
        let mut u = format!("{}{}", self.url, path);
        if !q.is_empty() {
            let qs: Vec<String> = q.iter().map(|(k, v)| format!("{k}={}", percent_encoding::utf8_percent_encode(v, percent_encoding::NON_ALPHANUMERIC))).collect();
            u.push('?');
            u.push_str(&qs.join("&"));
        }
        u
    }
    fn json(&self, r: std::result::Result<reqwest::blocking::Response, reqwest::Error>) -> Result<Value> {
        let r = r.map_err(|e| E::msg(format!("Could not reach the other computer over the private link: {e}")))?;
        let status = r.status();
        let v: Value = r.json().unwrap_or(Value::Null);
        if !status.is_success() {
            let msg = v["error"].as_str().unwrap_or("request failed").to_string();
            if status == StatusCode::UNAUTHORIZED {
                return Err(E::msg("The other computer did not accept this link key. Pair again with a new link code."));
            }
            return Err(E::msg(format!("{msg} (HTTP {})", status.as_u16())));
        }
        Ok(v)
    }
    fn get(&self, path: &str, q: &[(&str, String)]) -> Result<Value> {
        self.json(self.http.get(self.url(path, q)).bearer_auth(&self.key).send())
    }
    fn post(&self, path: &str, b: Value) -> Result<Value> {
        self.json(self.http.post(self.url(path, &[])).bearer_auth(&self.key).json(&b).send())
    }
    fn info(&self) -> Result<Value> {
        self.get("/api/servers/link/info", &[])
    }
    fn list(&self, path: &str, hashes: bool) -> Result<Value> {
        self.get("/api/servers/link/list", &[("path", path.into()), ("hashes", if hashes { "1".into() } else { "0".into() })])
    }

    /// Send one local file to remote spec.
    fn send_file(&self, local: &Path, remote: &str, opts: &TransferOpts, rep: &mut TransferReport) -> Result<()> {
        let size = fs::metadata(local)?.len();
        let sha = sha256_file(local)?;
        let mtime = fs::metadata(local)?.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(0);
        let st = self.get("/api/servers/link/offset", &[("path", remote.into()), ("sha256", sha.clone())])?;
        if opts.skip_same && st["existing"]["sha256"].as_str() == Some(sha.as_str()) {
            rep.skipped += 1;
            return Ok(());
        }
        let mut offset = st["offset"].as_u64().unwrap_or(0);
        if offset > 0 {
            // Only resume if the bytes already there match the start of our file.
            let theirs = st["prefix_sha256"].as_str().unwrap_or("");
            if offset > size || sha256_prefix(local, offset)? != theirs {
                offset = 0;
            }
        }
        if offset > 0 {
            rep.resumed_bytes += offset;
            progress(opts, &format!("  resuming {remote} at {} of {}", human(offset), human(size)));
        }
        let mut f = open_shared(local)?;
        f.seek(SeekFrom::Start(offset))?;
        let started = offset;
        let mut sent_now;
        while offset < size {
            let want = CHUNK.min(size - offset) as usize;
            let mut buf = vec![0u8; want];
            f.read_exact(&mut buf)?;
            let r = self.http.put(self.url("/api/servers/link/put", &[("path", remote.into()), ("sha256", sha.clone()), ("offset", offset.to_string()), ("size", size.to_string())]))
                .bearer_auth(&self.key).body(buf).send();
            let v = self.json(r)?;
            offset = v["offset"].as_u64().unwrap_or(offset + want as u64);
            sent_now = offset - started;
            progress(opts, &format!("  sending {remote}: {} / {} ({}%)", human(offset), human(size), if size > 0 { offset * 100 / size } else { 100 }));
            if let Some(limit) = opts.stop_after {
                if sent_now >= limit && offset < size {
                    return Err(E::msg(format!("Stopped on purpose after {} (test of resume). Run the same command again to resume.", human(sent_now))));
                }
            }
        }
        let done = self.post("/api/servers/link/finish", json!({"path": remote, "sha256": sha, "size": size, "mtime": mtime}))?;
        if done["sha256"].as_str() != Some(sha.as_str()) {
            return Err(E::msg(format!("Checksum mismatch for {remote}.")));
        }
        rep.files += 1;
        rep.bytes += size;
        Ok(())
    }

    /// Fetch one remote file into local path.
    fn pull_file(&self, remote: &str, local: &Path, opts: &TransferOpts, rep: &mut TransferReport) -> Result<()> {
        if let Some(p) = local.parent() {
            fs::create_dir_all(p)?;
        }
        let part = part_path(local);
        let meta = meta_path(local);
        // Learn size and checksum with a zero-length read.
        let head = self.http.get(self.url("/api/servers/link/get", &[("path", remote.into()), ("offset", "0".into()), ("len", "0".into())]))
            .bearer_auth(&self.key).send().map_err(|e| E::msg(format!("Could not reach the other computer: {e}")))?;
        if !head.status().is_success() {
            let s = head.status();
            let v: Value = head.json().unwrap_or(Value::Null);
            return Err(E::msg(format!("{} (HTTP {})", v["error"].as_str().unwrap_or("download failed"), s.as_u16())));
        }
        let hdr = |n: &str| head.headers().get(n).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
        let size: u64 = hdr("x-osminiai-size").parse().unwrap_or(0);
        let sha = hdr("x-osminiai-sha256");
        if opts.skip_same && local.is_file() && sha256_file(local).ok().as_deref() == Some(sha.as_str()) {
            rep.skipped += 1;
            return Ok(());
        }
        let mut offset = 0;
        if read_json(&meta)["sha256"].as_str() == Some(sha.as_str()) {
            offset = fs::metadata(&part).map(|m| m.len()).unwrap_or(0).min(size);
        }
        if offset > 0 {
            rep.resumed_bytes += offset;
            progress(opts, &format!("  resuming {remote} at {} of {}", human(offset), human(size)));
        }
        let mut f = fs::OpenOptions::new().create(true).write(true).truncate(offset == 0).open(&part)?;
        write_private(&meta, json!({"sha256": sha, "size": size}).to_string().as_bytes())?;
        f.seek(SeekFrom::Start(offset))?;
        let started = offset;
        while offset < size {
            let r = self.http.get(self.url("/api/servers/link/get", &[("path", remote.into()), ("offset", offset.to_string()), ("len", CHUNK.to_string())]))
                .bearer_auth(&self.key).send().map_err(|e| E::msg(format!("Download interrupted: {e}. Run the same command again to resume.")))?;
            if !r.status().is_success() {
                return Err(E::msg(format!("Download failed (HTTP {}).", r.status().as_u16())));
            }
            if r.headers().get("x-osminiai-sha256").and_then(|v| v.to_str().ok()) != Some(sha.as_str()) {
                return Err(E::msg(format!("{remote} changed on the other computer during the download. Run it again.")));
            }
            let b = r.bytes().map_err(|e| E::msg(format!("Download interrupted: {e}. Run the same command again to resume.")))?;
            if b.is_empty() {
                return Err(E::msg("Download stopped early. Run the same command again to resume."));
            }
            f.write_all(&b)?;
            offset += b.len() as u64;
            progress(opts, &format!("  receiving {remote}: {} / {} ({}%)", human(offset), human(size), offset * 100 / size));
            if let Some(limit) = opts.stop_after {
                if offset - started >= limit && offset < size {
                    f.sync_data().ok();
                    return Err(E::msg(format!("Stopped on purpose after {} (test of resume). Run the same command again to resume.", human(offset - started))));
                }
            }
        }
        f.sync_data().ok();
        drop(f);
        let got = sha256_file(&part)?;
        if got != sha {
            let _ = fs::remove_file(&part);
            return Err(E::msg(format!("Checksum mismatch for {remote}: the received copy was damaged.")));
        }
        fs::rename(&part, local)?;
        let _ = fs::remove_file(&meta);
        rep.files += 1;
        rep.bytes += size;
        Ok(())
    }
}

/// Auto-route a Blender render only when this computer cannot do it well itself.
/// A PC that has both Blender and a GPU keeps the job, unless the caller asks for another computer.
pub(crate) fn should_route_render_remotely(
    explicit_remote: bool,
    local_cpu: bool,
    has_local_blender: bool,
    has_gpu: bool,
    has_peers: bool,
) -> bool {
    if explicit_remote {
        return true;
    }
    if local_cpu {
        return false;
    }
    if !has_local_blender {
        return has_peers;
    }
    !has_gpu && has_peers
}

pub(crate) fn find_render_peer(home: &Path, preferred: Option<&str>) -> Result<Option<(Peer, Value)>> {
    let mut fallback = None;
    for p in peers(home) {
        if preferred.is_some_and(|name| !p.name.eq_ignore_ascii_case(name)) { continue; }
        let c = Client::new(&p)?;
        let request = c.http.get(c.url("/api/servers/link/info", &[])).bearer_auth(&c.key)
            .timeout(std::time::Duration::from_secs(3));
        let Ok(info) = c.json(request.send()) else { continue };
        if info["allow_render"] != true || info["has_blender"] != true { continue; }
        if info["has_gpu"] == true { return Ok(Some((p, info))); }
        fallback.get_or_insert((p, info));
    }
    Ok(fallback)
}

pub(crate) fn run_remote_blender(
    home: &Path, peer_name: Option<&str>, tool: &str, args: &Value,
    local_inputs: &[(String, PathBuf)], out_dir: &Path,
) -> Result<Value> {
    let Some((peer, _)) = find_render_peer(home, peer_name)? else {
        if !local_has_blender(home) {
            if let Some(message) = crate::tool_detect::unavailable_for("blender") {
                return Err(E::msg(message));
            }
        }
        return Err(E::msg(if !local_has_blender(home) {
            "This computer has no Blender installed and no linked PC with Blender and remote rendering enabled was found. On the PC run 'osminiai servers link-code' and 'osminiai servers allow-render on'. Copy the code file privately here and run 'osminiai servers add --name pc --code-file link-code.txt'."
        } else {
            "No linked PC with Blender and remote rendering enabled was found. Run 'osminiai servers allow-render on' on your GPU PC or pass --local-cpu to use the slow local CPU."
        }));
    };
    let c = Client::new(&peer)?;
    let id = random_hex();
    let base = format!("received/render-jobs/{id}");
    let opts = TransferOpts { quiet: true, ..Default::default() };
    let mut report = TransferReport::default();
    if tool != "headless_blender_render" {
        return Err(E::msg("Only rendering a .blend file can be sent to another computer. Blender scripts stay on this computer."));
    }
    for (name, path) in local_inputs {
        render_path(name)?;
        c.send_file(path, &format!("{base}/in/{name}"), &opts, &mut report)?;
    }
    let mut body = json!({"tool": tool, "job_id": id});
    for &key in RENDER_FIELDS {
        if let Some(value) = args.get(key) { body[key] = value.clone(); }
    }
    let response = c.json(c.http.post(c.url("/api/servers/link/render", &[])).bearer_auth(&c.key)
        .timeout(std::time::Duration::from_millis(render_timeout(args) + 30_000)).json(&body).send())?;
    let names: Vec<String> = serde_json::from_value(response["outputs"].clone())?;
    let output = args["output"].as_str().unwrap_or("render.png");
    for name in names {
        render_path(&name)?;
        if name != output && !is_render_frame(output, &name) {
            return Err(E::msg("The render PC returned an unexpected output name."));
        }
        let local = resolve(out_dir, &Node::default(), &name, true).map_err(E::msg)?;
        c.pull_file(&format!("{base}/out/{name}"), &local, &opts, &mut report)?;
    }
    Ok(response)
}

fn render_cli(home: &Path, scene: Option<PathBuf>, script: Option<PathBuf>, output: &Path,
              engine: Option<String>, to: Option<&str>, local_cpu: bool) -> Result<Value> {
    let tool = if script.is_some() { "headless_blender_python" } else { "headless_blender_render" };
    let wants_remote = to.is_some() || !local_has_blender(home) || (!local_has_gpu() && !local_cpu);
    if script.is_some() && wants_remote {
        return Err(E::msg("Blender scripts cannot be sent to another computer. Only rendering a .blend file can run on a linked PC. Run the script on a computer that has Blender."));
    }
    let filename = |p: &Path| -> Result<String> {
        let name = p.file_name().and_then(|s| s.to_str()).unwrap_or_default();
        Ok(render_path(name)?.to_owned())
    };
    let mut args = json!({"tool": tool, "output": filename(output)?, "engine": engine});
    let mut inputs = Vec::new();
    for (key, file) in [("scene", scene), ("script", script)] {
        if let Some(file) = file {
            let name = filename(&file)?;
            args[key] = json!(name);
            inputs.push((name, file));
        }
    }
    let stage = tempfile::tempdir()?;
    let out = stage.path().join("out");
    let mut result = if wants_remote {
        run_remote_blender(home, to, tool, &args, &inputs, &out)?
    } else {
        if local_cpu {
            args["engine"] = json!("CYCLES");
            args["device"] = json!("CPU");
        }
        let dir = stage.path().join("in");
        fs::create_dir(&dir)?;
        for (name, path) in inputs { fs::copy(path, dir.join(name))?; }
        tokio::runtime::Builder::new_current_thread().enable_all().build()?
            .block_on(execute_render(home, stage.path(), &args, &hostname(), false))?
    };
    if result["ok"] != true {
        return Err(E::msg(format!("Blender failed: {}", result["stderr"].as_str().unwrap_or_default())));
    }
    let name = result["outputs"][0].as_str().ok_or_else(|| E::msg("Blender did not produce the requested output."))?;
    if let Some(parent) = output.parent() { fs::create_dir_all(parent)?; }
    fs::copy(out.join(name), output)?;
    result["outputs"] = json!([output]);
    Ok(result)
}

fn join_spec(base: &str, rel: &str) -> String {
    if rel.is_empty() { base.to_string() }
    else if base.is_empty() || base.ends_with(':') || base.ends_with('/') { format!("{base}{rel}") }
    else { format!("{base}/{rel}") }
}

fn local_spec_path(home: &Path, spec: &str) -> Result<PathBuf> {
    let n = node(home)?;
    resolve(home, &n, spec, false).map_err(E::msg)
}

/// Send a local file or folder to a peer.
pub fn send(home: &Path, peer_name: &str, local: &str, remote: &str, opts: &TransferOpts) -> Result<TransferReport> {
    let p = peer(home, peer_name)?;
    let c = Client::new(&p)?;
    c.info()?;
    let src = local_spec_path(home, local)?;
    let meta = fs::symlink_metadata(&src).map_err(|_| E::msg(format!("'{local}' does not exist on this computer.")))?;
    let mut rep = TransferReport { verified: true, ..Default::default() };
    if meta.is_file() {
        let rmeta = c.list(remote, false).ok();
        let target = if rmeta.as_ref().map(|v| v["kind"] == "dir").unwrap_or(false) {
            join_spec(remote, &src.file_name().unwrap_or_default().to_string_lossy())
        } else { remote.to_string() };
        c.send_file(&src, &target, opts, &mut rep)?;
    } else {
        let mut entries = Vec::new();
        walk(&src, &mut entries, "", false)?;
        c.post("/api/servers/link/mkdir", json!({"path": remote}))?;
        for e in &entries {
            let rel = e["path"].as_str().unwrap_or("");
            if e["dir"] == true {
                c.post("/api/servers/link/mkdir", json!({"path": join_spec(remote, rel)}))?;
            }
        }
        for e in &entries {
            if e["dir"] == true { continue; }
            let rel = e["path"].as_str().unwrap_or("");
            c.send_file(&src.join(rel), &join_spec(remote, rel), opts, &mut rep)?;
        }
    }
    Ok(rep)
}

/// Pull a file or folder from a peer.
pub fn pull(home: &Path, peer_name: &str, remote: &str, local: &str, opts: &TransferOpts) -> Result<TransferReport> {
    let p = peer(home, peer_name)?;
    let c = Client::new(&p)?;
    let n = node(home)?;
    let dst = resolve(home, &n, local, true).map_err(E::msg)?;
    let listing = c.list(remote, false)?;
    let mut rep = TransferReport { verified: true, ..Default::default() };
    if listing["kind"] == "file" {
        let target = if dst.is_dir() { dst.join(Path::new(remote).file_name().unwrap_or_default()) } else { dst.clone() };
        c.pull_file(remote, &target, opts, &mut rep)?;
    } else {
        fs::create_dir_all(&dst)?;
        for e in listing["entries"].as_array().cloned().unwrap_or_default() {
            let rel = e["path"].as_str().unwrap_or("");
            if rel.split('/').any(|s| s == "..") { continue; }
            if e["dir"] == true {
                fs::create_dir_all(dst.join(rel))?;
            } else {
                c.pull_file(&join_spec(remote, rel), &dst.join(rel), opts, &mut rep)?;
            }
        }
    }
    Ok(rep)
}

// ---------------------------------------------------------------- folder sync
type Snap = BTreeMap<String, String>;

fn local_snap(base: &Path) -> Result<Snap> {
    let mut out = Vec::new();
    if base.is_dir() {
        walk(base, &mut out, "", true)?;
    }
    Ok(out.into_iter().filter(|e| e["dir"] != true).map(|e| (e["path"].as_str().unwrap_or("").to_string(), e["sha256"].as_str().unwrap_or("").to_string())).collect())
}

fn remote_snap(c: &Client, spec: &str) -> Result<Snap> {
    let l = c.list(spec, true)?;
    if l["kind"] == "file" {
        return Err(E::msg("Sync needs folders on both sides."));
    }
    Ok(l["entries"].as_array().cloned().unwrap_or_default().into_iter().filter(|e| e["dir"] != true)
        .map(|e| (e["path"].as_str().unwrap_or("").to_string(), e["sha256"].as_str().unwrap_or("").to_string())).collect())
}

fn stamp() -> String {
    let t = now();
    format!("{t}")
}

fn conflict_name(rel: &str, who: &str) -> String {
    let p = Path::new(rel);
    let stem = p.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let ext = p.extension().map(|s| format!(".{}", s.to_string_lossy())).unwrap_or_default();
    let name = format!("{stem}.conflict-{who}-{}{ext}", stamp());
    match p.parent().map(|d| d.to_string_lossy().to_string()).filter(|d| !d.is_empty()) {
        Some(d) => format!("{d}/{name}"),
        None => name,
    }
}

fn safe_name(s: &str) -> String {
    s.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect()
}

/// mode: "push" (this computer -> server), "pull" (server -> this computer), "two-way".
/// conflicts: "keep-both" (default), "newer", "local", "remote".
/// Nothing is ever deleted by sync.
pub fn sync(home: &Path, peer_name: &str, local: &str, remote: &str, mode: &str, conflicts: &str, opts: &TransferOpts) -> Result<Value> {
    if !matches!(mode, "push" | "pull" | "two-way") {
        return Err(E::msg("Mode must be push, pull or two-way."));
    }
    if !matches!(conflicts, "keep-both" | "newer" | "local" | "remote") {
        return Err(E::msg("Conflict handling must be keep-both, newer, local or remote."));
    }
    let p = peer(home, peer_name)?;
    let c = Client::new(&p)?;
    let n = node(home)?;
    let base = resolve(home, &n, local, true).map_err(E::msg)?;
    fs::create_dir_all(&base)?;
    c.post("/api/servers/link/mkdir", json!({"path": remote}))?;
    let l = local_snap(&base)?;
    let r = remote_snap(&c, remote)?;
    let state_path = dir(home).join("sync").join(format!("{}-{}.json", safe_name(peer_name), hex::encode(Sha256::digest(format!("{local}|{remote}|{mode}").as_bytes()))[..12].to_string()));
    let prev: BTreeMap<String, Value> = read_json(&state_path)["files"].as_object().map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect()).unwrap_or_default();
    let mut paths: Vec<String> = l.keys().chain(r.keys()).cloned().collect();
    paths.sort();
    paths.dedup();
    let mut log = Vec::new();
    let mut rep = TransferReport { verified: true, ..Default::default() };
    let mut o = opts.clone();
    o.skip_same = true;
    let (mut sent, mut pulled, mut conflict_count) = (0usize, 0usize, 0usize);
    let mut push_one = |rel: &str, rep: &mut TransferReport| {
        sent += 1;
        c.send_file(&base.join(rel), &join_spec(remote, rel), &o, rep)
    };
    let mut pull_one = |rel: &str, rep: &mut TransferReport| {
        pulled += 1;
        c.pull_file(&join_spec(remote, rel), &base.join(rel), &o, rep)
    };
    for rel in &paths {
        let lh = l.get(rel);
        let rh = r.get(rel);
        if lh.is_some() && lh == rh {
            continue;
        }
        let action = match mode {
            "push" => match (lh, rh) {
                (Some(_), None) => "push",
                (Some(_), Some(_)) => if conflicts == "remote" { "skip" } else { "push" },
                _ => "skip",
            },
            "pull" => match (lh, rh) {
                (None, Some(_)) => "pull",
                (Some(_), Some(_)) => if conflicts == "local" { "skip" } else { "pull" },
                _ => "skip",
            },
            _ => {
                let before = prev.get(rel);
                let bl = before.and_then(|b| b["local"].as_str());
                let br = before.and_then(|b| b["remote"].as_str());
                let lchanged = lh.map(|s| s.as_str()) != bl;
                let rchanged = rh.map(|s| s.as_str()) != br;
                match (lh, rh) {
                    (Some(_), None) => if before.is_some() && !lchanged { "skip" } else { "push" },
                    (None, Some(_)) => if before.is_some() && !rchanged { "skip" } else { "pull" },
                    (Some(_), Some(_)) => match (lchanged, rchanged) {
                        (true, false) => "push",
                        (false, true) => "pull",
                        (false, false) => "pull",
                        (true, true) => "conflict",
                    },
                    _ => "skip",
                }
            }
        };
        match action {
            "push" => { push_one(rel, &mut rep)?; log.push(json!({"path": rel, "action": "sent"})); }
            "pull" => { pull_one(rel, &mut rep)?; log.push(json!({"path": rel, "action": "received"})); }
            "conflict" => {
                conflict_count += 1;
                match conflicts {
                    "local" => { push_one(rel, &mut rep)?; log.push(json!({"path": rel, "action": "conflict: kept this computer's copy"})); }
                    "remote" => { pull_one(rel, &mut rep)?; log.push(json!({"path": rel, "action": "conflict: kept the server's copy"})); }
                    "newer" => {
                        let lm = fs::metadata(base.join(rel))?.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(0);
                        let listing = c.list(&join_spec(remote, rel), false)?;
                        let _ = listing;
                        // Fall back to keeping both when times cannot be compared reliably.
                        let _ = lm;
                        let cn = conflict_name(rel, &safe_name(peer_name));
                        fs::rename(base.join(rel), base.join(&cn))?;
                        pull_one(rel, &mut rep)?;
                        log.push(json!({"path": rel, "action": "conflict: kept both", "kept_local_as": cn}));
                    }
                    _ => {
                        // keep both: the server's copy becomes the file, this computer's copy is kept beside it, and both go to the server.
                        let cn = conflict_name(rel, "this-computer");
                        fs::copy(base.join(rel), base.join(&cn))?;
                        pull_one(rel, &mut rep)?;
                        push_one(&cn, &mut rep)?;
                        log.push(json!({"path": rel, "action": "conflict: kept both", "kept_local_as": cn}));
                    }
                }
            }
            _ => {}
        }
    }
    // Record the state after syncing.
    let l2 = local_snap(&base)?;
    let r2 = remote_snap(&c, remote)?;
    let mut files = serde_json::Map::new();
    for k in l2.keys().chain(r2.keys()) {
        files.insert(k.clone(), json!({"local": l2.get(k), "remote": r2.get(k)}));
    }
    write_private(&state_path, json!({"peer": peer_name, "local": local, "remote": remote, "mode": mode, "at": now(), "files": files}).to_string().as_bytes())?;
    Ok(json!({"ok": true, "mode": mode, "conflicts": conflicts, "changes": log, "files_copied": rep.files, "bytes": rep.bytes, "resumed_bytes": rep.resumed_bytes,
        "sent": sent, "pulled": pulled, "unchanged": paths.len() - log.len(), "conflict_count": conflict_count,
        "note": "Sync never deletes files. Files removed on one side stay on the other."}))
}

/// Back up a server's agent data (and optionally more folders) to this computer.
pub fn backup(home: &Path, peer_name: &str, extra: &[String], opts: &TransferOpts) -> Result<Value> {
    let p = peer(home, peer_name)?;
    let mut folders: Vec<String> = vec!["agents".into(), "bots".into(), "cloud-server".into(), "memory".into(), "workspaces".into(), "team".into()];
    folders.extend(extra.iter().cloned());
    let stamp = stamp();
    let dest_root = home.join("server-backups").join(safe_name(peer_name)).join(&stamp);
    let mut done = Vec::new();
    let mut skipped = Vec::new();
    let mut total = TransferReport { verified: true, ..Default::default() };
    let c = Client::new(&p)?;
    for f in &folders {
        match c.list(f, false) {
            Ok(_) => {
                let r = pull(home, peer_name, f, &format!("server-backups/{}/{}/{}", safe_name(peer_name), stamp, f.replace(':', "/")), opts)?;
                total.files += r.files;
                total.bytes += r.bytes;
                total.resumed_bytes += r.resumed_bytes;
                done.push(f.clone());
            }
            Err(_) => skipped.push(f.clone()),
        }
    }
    let manifest = json!({"peer": peer_name, "kind": p.kind, "at": now(), "folders": done, "not_present": skipped, "files": total.files, "bytes": total.bytes, "checksums": "every file checked with SHA-256"});
    fs::create_dir_all(&dest_root)?;
    fs::write(dest_root.join("backup.json"), serde_json::to_string_pretty(&manifest)?)?;
    let mut out = manifest;
    out["saved_to"] = json!(dest_root);
    out["ok"] = json!(true);
    Ok(out)
}

// ---------------------------------------------------------------- preflight, sleep, setup
fn run_out(cmd: &str, args: &[&str]) -> Option<String> {
    let mut c = Command::new(cmd);
    c.args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x08000000);
    }
    let o = c.output().ok()?;
    Some(String::from_utf8_lossy(&o.stdout).to_string())
}

fn memory_bytes() -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        let t = fs::read_to_string("/proc/meminfo").ok()?;
        let kb: u64 = t.lines().find(|l| l.starts_with("MemTotal:"))?.split_whitespace().nth(1)?.parse().ok()?;
        return Some(kb * 1024);
    }
    #[cfg(windows)]
    {
        let t = run_out("powershell.exe", &["-NoProfile", "-NonInteractive", "-Command", "(Get-CimInstance Win32_ComputerSystem).TotalPhysicalMemory"])?;
        return t.trim().parse().ok();
    }
    #[allow(unreachable_code)]
    None
}

fn disk_free(path: &Path) -> Option<u64> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let c = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
        let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
        if unsafe { libc::statvfs(c.as_ptr(), &mut s) } == 0 {
            return Some(s.f_bavail as u64 * s.f_frsize as u64);
        }
        return None;
    }
    #[cfg(windows)]
    {
        let drive = path.to_string_lossy().chars().next().unwrap_or('C');
        let t = run_out("powershell.exe", &["-NoProfile", "-NonInteractive", "-Command", &format!("(Get-PSDrive -Name {drive}).Free")])?;
        return t.trim().parse().ok();
    }
    #[allow(unreachable_code)]
    None
}

pub fn preflight(home: &Path) -> Value {
    let mem = memory_bytes();
    let _ = fs::create_dir_all(home);
    let disk = disk_free(home);
    let mut warnings = Vec::new();
    if let Some(m) = mem {
        if m < 2 * 1024 * 1024 * 1024 - 64 * 1024 * 1024 {
            warnings.push(format!("This computer has {} of memory. OSminiAI with agents and the browser needs at least 2 GB; it may be slow or stop.", human(m)));
        }
    }
    if let Some(d) = disk {
        if d < 3 * 1024 * 1024 * 1024 {
            warnings.push(format!("Only {} of disk space is free. Allow at least 3 GB for OSminiAI, the browser and agent data.", human(d)));
        }
    }
    let arch = std::env::consts::ARCH;
    if !(arch == "x86_64" || arch == "aarch64") {
        warnings.push(format!("Processor type {arch} is not one of the tested ones (x86_64, arm64)."));
    }
    json!({"ok": warnings.is_empty(), "os": std::env::consts::OS, "arch": arch,
        "memory_bytes": mem, "memory": mem.map(human), "disk_free_bytes": disk, "disk_free": disk.map(human),
        "warnings": warnings})
}

fn sleep_check() -> Value {
    let mut on = None;
    let mut details = Vec::new();
    let how: Vec<&str>;
    if cfg!(windows) {
        if let Some(t) = run_out("powercfg", &["/query", "SCHEME_CURRENT", "SUB_SLEEP", "STANDBYIDLE"]) {
            let idx: Vec<u64> = t.lines().filter(|l| l.contains("Current") && l.contains("Index")).filter_map(|l| l.split(':').nth(1)).filter_map(|v| u64::from_str_radix(v.trim().trim_start_matches("0x"), 16).ok()).collect();
            if !idx.is_empty() {
                on = Some(idx.iter().any(|v| *v != 0));
                details.push(format!("Windows sleep timers (seconds, 0 = never): {idx:?}"));
            }
        }
        if let Some(t) = run_out("powercfg", &["/query", "SCHEME_CURRENT", "SUB_SLEEP", "HIBERNATEIDLE"]) {
            let idx: Vec<u64> = t.lines().filter(|l| l.contains("Current") && l.contains("Index")).filter_map(|l| l.split(':').nth(1)).filter_map(|v| u64::from_str_radix(v.trim().trim_start_matches("0x"), 16).ok()).collect();
            if idx.iter().any(|v| *v != 0) {
                on = Some(true);
                details.push(format!("Windows hibernate timers (seconds): {idx:?}"));
            }
        }
        how = vec![
            "Open Settings > System > Power (& battery).",
            "Set 'When plugged in, put my device to sleep after' to Never.",
            "On a laptop, also set what closing the lid does to 'Do nothing' (Control Panel > Power Options > Choose what closing the lid does).",
            "Or run in a terminal: powercfg /change standby-timeout-ac 0   and   powercfg /change hibernate-timeout-ac 0",
        ];
    } else {
        let masked = run_out("systemctl", &["is-enabled", "sleep.target"]).map(|s| s.trim().to_string());
        if let Some(m) = &masked {
            details.push(format!("sleep.target is {m}"));
            if m == "masked" {
                on = Some(false);
            }
        }
        if let Ok(t) = fs::read_to_string("/etc/systemd/logind.conf") {
            for l in t.lines().filter(|l| l.trim_start().starts_with("IdleAction=") || l.trim_start().starts_with("HandleLidSwitch=")) {
                details.push(l.trim().to_string());
                if l.contains("sleep") || l.contains("hibernate") || l.contains("suspend") {
                    on = Some(true);
                }
            }
        }
        if on.is_none() && masked.is_some() {
            // Sleep is possible unless it was turned off.
            on = Some(true);
        }
        how = vec![
            "Turn off automatic sleep: sudo systemctl mask sleep.target suspend.target hibernate.target hybrid-sleep.target",
            "On a laptop, also stop sleep when the lid closes: in /etc/systemd/logind.conf set HandleLidSwitch=ignore, then run sudo systemctl restart systemd-logind",
            "Keep it plugged in and connected to the network.",
            "To allow sleep again later: sudo systemctl unmask sleep.target suspend.target hibernate.target hybrid-sleep.target",
        ];
    }
    let message = match on {
        Some(true) => "Sleep or hibernate may be on. If this computer sleeps, your agents and Team stop until it wakes. Turn sleep off:",
        Some(false) => "Sleep looks turned off, so this computer can stay on as a server.",
        None => "Could not tell whether sleep is on. Make sure this computer never sleeps:",
    };
    json!({"sleep_may_be_on": on, "message": message, "details": details, "how_to_turn_off": how})
}

fn tailscale_ip() -> Option<String> {
    let t = run_out("tailscale", &["ip", "-4"]).or_else(|| run_out(r"C:\Program Files\Tailscale\tailscale.exe", &["ip", "-4"]))?;
    t.lines().map(|l| l.trim().to_string()).find(|l| l.starts_with("100."))
}

fn feed_port(home: &Path) -> u16 {
    read_json(&home.join("companion.json"))["remote_port"].as_u64().unwrap_or(7429) as u16
}

/// Turn on the Team feed (Remote Agent Feed) so other devices can pair, without UPnP.
fn enable_feed(home: &Path) -> Result<()> {
    fs::create_dir_all(home)?;
    let path = home.join("companion.json");
    let mut v = read_json(&path);
    if !v.is_object() {
        v = json!({});
    }
    v["remote_enabled"] = json!(true);
    v["remote_upnp"] = json!(false);
    let has = v["remote_token"].as_str().map(|s| !s.is_empty()).unwrap_or(false);
    if !has {
        v["remote_token"] = json!(random_hex());
    }
    write_private(&path, serde_json::to_string_pretty(&v)?.as_bytes())
}

fn service_paths(home: &Path) -> (PathBuf, PathBuf) {
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("osminiai"));
    (exe, fs::canonicalize(home).unwrap_or_else(|_| home.to_path_buf()))
}

pub fn setup_server(home: &Path, apply: bool, port: u16) -> Result<Value> {
    let pre = preflight(home);
    let sleep = sleep_check();
    let (exe, h) = service_paths(home);
    let mut steps = Vec::new();
    let mut installed = Value::Null;
    if apply {
        match crate::agent_guides::install(home, None, true) {
            Ok(g) => steps.push(format!("Wrote the guides AI tools read ({} files).", g["files"].as_array().map(|a| a.len()).unwrap_or(0))),
            Err(e) => steps.push(format!("Could not write the AI guides: {e}")),
        }
        enable_feed(home)?;
        let mut n = node(home)?;
        n.role = "spare-server".into();
        save_node(home, &n)?;
        steps.push("Turned on the Team link (Remote Agent Feed) without router port forwarding.".to_string());
    }
    if cfg!(windows) {
        let task = "OSminiAI Server";
        let tr = format!("\"{}\" --home \"{}\" --no-mini --no-update-check ui --port {port}", exe.display(), h.display());
        if apply {
            let o = run_out("schtasks", &["/Create", "/TN", task, "/SC", "ONSTART", "/RL", "LIMITED", "/F", "/TR", &tr]);
            let ok = run_out("schtasks", &["/Query", "/TN", task]).map(|s| s.contains(task)).unwrap_or(false);
            if ok {
                installed = json!({"kind": "windows-startup-task", "task": task});
                steps.push("Created the Windows startup task 'OSminiAI Server' (starts when the computer starts).".into());
                let _ = run_out("schtasks", &["/Run", "/TN", task]);
            } else {
                let startup = std::env::var_os("APPDATA").map(|a| PathBuf::from(a).join(r"Microsoft\Windows\Start Menu\Programs\Startup"));
                if let Some(s) = startup {
                    fs::create_dir_all(&s)?;
                    let cmd = format!("@echo off\r\nstart \"\" /min {tr}\r\n");
                    fs::write(s.join("OSminiAI Server.cmd"), cmd)?;
                    installed = json!({"kind": "windows-startup-folder", "path": s.join("OSminiAI Server.cmd")});
                    steps.push("Windows did not allow a startup task without administrator rights, so a shortcut was put in your Startup folder. It starts when you sign in.".into());
                }
                let _ = o;
            }
        } else {
            steps.push(format!("Would create the Windows startup task: schtasks /Create /TN \"{task}\" /SC ONSTART /TR '{tr}'"));
        }
    } else if cfg!(target_os = "linux") {
        let unit = format!("[Unit]\nDescription=OSminiAI server (always-on Team hub)\nAfter=network-online.target\nWants=network-online.target\n\n[Service]\nExecStart=\"{}\" --home \"{}\" --no-mini --no-update-check ui --port {port}\nRestart=always\nRestartSec=5\nEnvironment=OSMINIAI_FEED_BIND=0.0.0.0\n\n[Install]\nWantedBy=default.target\n", exe.display(), h.display());
        let unit_dir = std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config/systemd/user"));
        if apply {
            let has_systemd = Path::new("/run/systemd/system").is_dir();
            if let (true, Some(d)) = (has_systemd, unit_dir) {
                fs::create_dir_all(&d)?;
                fs::write(d.join("osminiai-server.service"), &unit)?;
                let user = std::env::var("USER").unwrap_or_default();
                let _ = run_out("systemctl", &["--user", "daemon-reload"]);
                let _ = run_out("systemctl", &["--user", "enable", "--now", "osminiai-server.service"]);
                let _ = run_out("loginctl", &["enable-linger", &user]);
                let active = run_out("systemctl", &["--user", "is-active", "osminiai-server.service"]).map(|s| s.trim().to_string()).unwrap_or_default();
                installed = json!({"kind": "systemd-user-service", "unit": d.join("osminiai-server.service"), "active": active});
                steps.push(format!("Installed the systemd service osminiai-server (state: {active}). It starts at boot, even before anyone signs in, if lingering could be turned on."));
            } else {
                let script = h.join("servers").join("start-server.sh");
                fs::create_dir_all(script.parent().unwrap())?;
                fs::write(&script, format!("#!/bin/sh\n# Starts OSminiAI as a server in the background (for computers without systemd).\nwhile true; do \"{}\" --home \"{}\" --no-mini --no-update-check ui --port {port}; sleep 5; done\n", exe.display(), h.display()))?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    fs::set_permissions(&script, fs::Permissions::from_mode(0o700))?;
                }
                installed = json!({"kind": "restart-loop-script", "script": script});
                steps.push("This Linux has no systemd, so a small restart script was written. Start it at boot from your system's startup method.".into());
            }
        } else {
            steps.push("Would install a systemd user service osminiai-server that starts at boot and restarts if it stops.".into());
        }
    } else {
        steps.push("Automatic start at boot is only set up on Linux and Windows.".into());
    }
    let ts = tailscale_ip();
    let fp = feed_port(home);
    Ok(json!({
        "ok": true, "applied": apply, "preflight": pre, "sleep": sleep, "installed": installed, "steps": steps,
        "team": {
            "tailscale_ip": ts,
            "team_link_address": ts.as_ref().map(|ip| format!("http://{ip}:{fp}")),
            "pair": "On this computer open the dashboard > Team > Add agent to get a private join code, or run 'osminiai team invite --bot <name> --yes'. On the other device run 'osminiai team join'. For servers, use 'osminiai servers link-code' here and 'osminiai servers add' on the other computer.",
            "tailscale_note": if ts.is_some() { "Tailscale is connected." } else { "Tailscale was not found or is not signed in. Install Tailscale on this computer and sign in to your own Tailscale account, or turn on the built-in Tailscale helper in Team." }
        },
        "spare_linux_install_from_pc": "To install or repair a Linux spare from your main PC over Tailscale: python3 cpu-box/cloud-server.py install --address <spare Tailscale IP 100.x.y.z> --user <login name> --yes"
    }))
}

pub fn remove_server(home: &Path) -> Result<Value> {
    let mut removed = Vec::new();
    if cfg!(windows) {
        let _ = run_out("schtasks", &["/Delete", "/TN", "OSminiAI Server", "/F"]);
        removed.push("Windows startup task".to_string());
        if let Some(a) = std::env::var_os("APPDATA") {
            let p = PathBuf::from(a).join(r"Microsoft\Windows\Start Menu\Programs\Startup\OSminiAI Server.cmd");
            if p.exists() { let _ = fs::remove_file(p); }
        }
    } else if let Some(h) = std::env::var_os("HOME") {
        let _ = run_out("systemctl", &["--user", "disable", "--now", "osminiai-server.service"]);
        let p = PathBuf::from(h).join(".config/systemd/user/osminiai-server.service");
        if p.exists() { fs::remove_file(p)?; }
        let _ = run_out("systemctl", &["--user", "daemon-reload"]);
        removed.push("systemd user service".to_string());
    }
    let mut n = node(home)?;
    n.role = "pc".into();
    save_node(home, &n)?;
    Ok(json!({"ok": true, "removed": removed, "note": "OSminiAI itself and your data were kept."}))
}

pub fn options() -> Value {
    json!({"ok": true, "options": [
        {"order": 1, "name": "Your own spare PC or laptop", "group": "your own computers", "card": "No card", "billing": "Nothing to pay except electricity", "duration": "As long as you keep it on", "how": "osminiai servers setup --yes on that computer"},
        {"order": 2, "name": "Another computer you own (desktop, mini PC)", "group": "your own computers", "card": "No card", "billing": "Nothing to pay except electricity", "duration": "As long as you keep it on", "how": "Same as a spare PC"},
        {"order": 3, "name": "Oracle Cloud Always Free", "group": "free cloud", "card": "Card asked only to check identity", "billing": "Free Arm allowance; do not upgrade to a paid account", "duration": "No end date, but Oracle may reclaim a server that sits idle for 7 days", "how": "free-ai-stack/cpu-box/CLOUD-SERVER-GUIDE.md"}
    ], "note": "Your own computers come first. OSminiAI never creates accounts, enters card details or upgrades plans."})
}

fn link_code(home: &Path, rotate: bool) -> Result<Value> {
    let mut n = node(home)?;
    if rotate {
        n.link_key = random_hex();
        save_node(home, &n)?;
    }
    enable_feed(home)?;
    let ts = tailscale_ip();
    let fp = feed_port(home);
    let url = ts.as_ref().map(|ip| format!("http://{ip}:{fp}")).unwrap_or_else(|| format!("http://<this computer's Tailscale IP>:{fp}"));
    let code = format!("osmlink1.{}.{}", base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, url.as_bytes()), n.link_key);
    let path = dir(home).join("link-code.txt");
    write_private(&path, code.as_bytes())?;
    Ok(json!({"ok": true, "saved_to": path, "team_link_address": url, "name": n.name,
        "note": "The link code is private and was saved to that file (not printed). Move the file to the other computer privately, then run: osminiai servers add --name <name> --code-file <file>. Restart OSminiAI on this computer if the Team link was just turned on."}))
}

fn add_peer(home: &Path, name: &str, code: &str, kind: &str, url_override: Option<&str>) -> Result<Value> {
    let code = code.trim();
    let rest = code.strip_prefix("osmlink1.").ok_or_else(|| E::msg("That is not an OSminiAI server link code."))?;
    let (u, key) = rest.split_once('.').ok_or_else(|| E::msg("The link code is incomplete."))?;
    let url = match url_override {
        Some(u) => u.to_string(),
        None => String::from_utf8(base64::Engine::decode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, u).map_err(|_| E::msg("The link code is damaged."))?).map_err(|_| E::msg("The link code is damaged."))?,
    };
    if !url.starts_with("http://") && !url.starts_with("https://") {
        return Err(E::msg("The link address is missing. Pass --url http://<Tailscale IP>:7429"));
    }
    let p = Peer { name: name.to_string(), url: url.clone(), key: key.to_string(), kind: kind.to_string(), node_id: String::new(), added: now() };
    let c = Client::new(&p)?;
    let info = c.info()?;
    let mut p = p;
    p.node_id = info["id"].as_str().unwrap_or("").to_string();
    if p.kind.is_empty() {
        p.kind = info["role"].as_str().unwrap_or("server").to_string();
    }
    let mut list = peers(home);
    list.retain(|x| !x.name.eq_ignore_ascii_case(name));
    list.push(p);
    save_peers(home, &list)?;
    Ok(json!({"ok": true, "added": name, "url": url, "remote_name": info["name"], "remote_role": info["role"], "remote_version": info["version"], "os": info["os"], "arch": info["arch"]}))
}

pub fn list(home: &Path) -> Value {
    let n = node(home).unwrap_or_default();
    let mut out = Vec::new();
    for p in peers(home) {
        let c = Client::new(&p).ok();
        let info = c.and_then(|c| c.info().ok());
        out.push(json!({"name": p.name, "url": p.url, "kind": p.kind, "online": info.is_some(),
            "remote_name": info.as_ref().map(|i| i["name"].clone()), "role": info.as_ref().map(|i| i["role"].clone()),
            "version": info.as_ref().map(|i| i["version"].clone()), "container": info.as_ref().map(|i| i["container"].clone())}));
    }
    json!({"ok": true, "this_computer": {"name": n.name, "role": n.role, "id": n.id}, "servers": out})
}

// ---------------------------------------------------------------- dashboard (local owner only)
async fn local_guard_ok(headers: &HeaderMap) -> bool {
    crate::dashboard::localhost_request(headers)
}

async fn ui_overview(State(s): State<DashboardState>, headers: HeaderMap) -> Response {
    if !local_guard_ok(&headers).await { return err(StatusCode::FORBIDDEN, "localhost only"); }
    let home = home_of(&s);
    let r = tokio::task::spawn_blocking(move || {
        let mut v = list(&home);
        v["preflight"] = preflight(&home);
        v["sleep"] = sleep_check();
        v["options"] = options()["options"].clone();
        v["backups"] = json!(fs::read_dir(home.join("server-backups")).ok().map(|d| d.filter_map(|e| e.ok().map(|e| e.file_name().to_string_lossy().to_string())).collect::<Vec<_>>()).unwrap_or_default());
        let n = node(&home).unwrap_or_default();
        v["allow_render"] = json!(n.allow_render);
        v["has_blender"] = json!(local_has_blender(&home));
        v
    }).await.unwrap_or(Value::Null);
    Json(r).into_response()
}

async fn ui_action(State(s): State<DashboardState>, headers: HeaderMap, Json(b): Json<Value>) -> Response {
    if !local_guard_ok(&headers).await { return err(StatusCode::FORBIDDEN, "localhost only"); }
    let home = home_of(&s);
    let r = tokio::task::spawn_blocking(move || -> Result<Value> {
        let g = |k: &str| b[k].as_str().unwrap_or("").to_string();
        let opts = TransferOpts { quiet: true, ..Default::default() };
        match g("action").as_str() {
            "setup" => setup_server(&home, b["yes"] == true, b["port"].as_u64().unwrap_or(7777) as u16),
            "remove-setup" => remove_server(&home),
            "link-code" => {
                let v = link_code(&home, b["rotate"] == true)?;
                // The owner sees the code only in their own local dashboard.
                let code = fs::read_to_string(dir(&home).join("link-code.txt")).unwrap_or_default();
                let mut v = v;
                v["code"] = json!(code);
                Ok(v)
            }
            "add" => {
                let code = if g("code").is_empty() { fs::read_to_string(g("code_file")).unwrap_or_default() } else { g("code") };
                let url = g("url");
                add_peer(&home, &g("name"), &code, &g("kind"), if url.is_empty() { None } else { Some(url.as_str()) })
            }
            "forget" => {
                let mut l = peers(&home);
                l.retain(|p| !p.name.eq_ignore_ascii_case(&g("name")));
                save_peers(&home, &l)?;
                Ok(json!({"ok": true}))
            }
            "send" => Ok(json!(send(&home, &g("name"), &g("from"), &g("to"), &opts)?)),
            "pull" => Ok(json!(pull(&home, &g("name"), &g("from"), &g("to"), &opts)?)),
            "sync" => sync(&home, &g("name"), &g("local"), &g("remote"), if g("mode").is_empty() { "two-way" } else { b["mode"].as_str().unwrap() }, if g("conflicts").is_empty() { "keep-both" } else { b["conflicts"].as_str().unwrap() }, &opts),
            "backup" => backup(&home, &g("name"), &[], &opts),
            "remote-list" => {
                let p = peer(&home, &g("name"))?;
                Client::new(&p)?.list(&g("path"), false)
            }
            "control" => {
                let p = peer(&home, &g("name"))?;
                Client::new(&p)?.post("/api/servers/link/control", json!({"action": if g("do").is_empty() { "status".into() } else { g("do") }}))
            }
            "allow-render" => set_render(&home, &g("state")),
            "allow-control" => {
                let mut n = node(&home)?;
                n.allow_control = g("state") == "on";
                save_node(&home, &n)?;
                Ok(json!({"ok": true, "allow_control": n.allow_control}))
            }
            _ => Err(E::msg("Unknown action.")),
        }
    }).await;
    match r {
        Ok(Ok(v)) => Json(v).into_response(),
        Ok(Err(e)) => err(StatusCode::BAD_REQUEST, e.to_string()),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

pub(crate) fn routes() -> Router<DashboardState> {
    Router::new()
        .route("/api/servers", get(ui_overview))
        .route("/api/servers/action", post(ui_action))
        .route_layer(axum::middleware::from_fn(team::local_only))
}

// ---------------------------------------------------------------- CLI
#[derive(Debug, Subcommand)]
pub enum Action {
    /// Show this computer, connected servers and whether each is online
    List,
    /// Write the guides AI tools read (AGENTS.md, CLAUDE.md, MCP settings, login note)
    Guides {
        #[arg(long)]
        yes: bool,
        /// Workspace folder that gets AGENTS.md and CLAUDE.md (default: current folder)
        #[arg(long)]
        workspace: Option<PathBuf>,
        /// Print the guide text instead
        #[arg(long)]
        show: bool,
    },
    /// Check memory, disk and processor type before using this computer as a server
    Preflight,
    /// Show whether sleep or hibernate may stop this computer
    SleepCheck,
    /// List server choices: your own computers first, then free cloud options
    Options,
    /// Set up this computer as an always-on OSminiAI server and Team hub
    Setup {
        /// Actually install the startup service (without it, only shows what would happen)
        #[arg(long)]
        yes: bool,
        /// Dashboard port
        #[arg(long, default_value_t = 7777)]
        port: u16,
    },
    /// Remove the startup service (keeps OSminiAI and your data)
    RemoveSetup {
        #[arg(long)]
        yes: bool,
    },
    /// Make a private link code so another computer can connect to this one
    LinkCode {
        /// Make a new key (computers paired with the old key must pair again)
        #[arg(long)]
        rotate: bool,
    },
    /// Connect to another server or PC with its link code
    Add {
        #[arg(long)]
        name: String,
        /// File that holds the link code
        #[arg(long)]
        code_file: PathBuf,
        /// Server kind: spare, oracle, pc
        #[arg(long, default_value = "")]
        kind: String,
        /// Use this address instead of the one in the code
        #[arg(long)]
        url: Option<String>,
    },
    /// Forget a connected server (no files are deleted)
    Forget {
        #[arg(long)]
        name: String,
    },
    /// Send a file or folder from this computer to a connected server
    Send {
        #[arg(long)]
        to: String,
        /// Local file or folder, optionally "root:path"
        #[arg(long)]
        from: String,
        /// Destination on the other computer (default: received/<name>)
        #[arg(long)]
        dest: Option<String>,
        /// Stop after this many bytes (to test resuming)
        #[arg(long, hide = true)]
        stop_after_bytes: Option<u64>,
    },
    /// Pull a file or folder from a connected server to this computer
    Pull {
        #[arg(long)]
        from: String,
        /// File or folder on the other computer
        #[arg(long)]
        path: String,
        /// Where to save it here (default: received)
        #[arg(long)]
        dest: Option<String>,
        #[arg(long, hide = true)]
        stop_after_bytes: Option<u64>,
    },
    /// Sync a folder with a connected server (never deletes)
    Sync {
        #[arg(long)]
        with: String,
        #[arg(long)]
        local: String,
        #[arg(long)]
        remote: String,
        #[arg(long, default_value = "two-way", value_parser = ["push", "pull", "two-way"])]
        mode: String,
        #[arg(long, default_value = "keep-both", value_parser = ["keep-both", "newer", "local", "remote"])]
        conflicts: String,
    },
    /// Back up a server's agent data to this computer
    Backup {
        #[arg(long)]
        from: String,
        /// Extra folder on the server to include
        #[arg(long = "folder")]
        folder: Vec<String>,
    },
    /// List files on a connected server
    Files {
        #[arg(long)]
        on: String,
        #[arg(long, default_value = "")]
        path: String,
    },
    /// Manage a connected server without SSH (status, logs, restart)
    Control {
        #[arg(long)]
        on: String,
        #[arg(default_value = "status")]
        action: String,
    },
    /// Allow or block remote restarts of this computer's container services
    AllowControl {
        #[arg(value_parser = ["on", "off"])]
        state: String,
    },
    /// Allow trusted linked computers to render .blend files on this PC (off by default)
    AllowRender {
        #[arg(value_parser = ["on", "off"])]
        state: String,
    },
    /// Render a .blend file locally or on a linked PC. Scripts run only on this computer.
    Render {
        #[arg(long)]
        scene: Option<PathBuf>,
        #[arg(long)]
        script: Option<PathBuf>,
        #[arg(long, default_value = "render.png")]
        output: PathBuf,
        #[arg(long, value_parser = ["EEVEE", "CYCLES"])]
        engine: Option<String>,
        #[arg(long, conflicts_with = "local_cpu")]
        to: Option<String>,
        #[arg(long)]
        local_cpu: bool,
    },
    /// Name this computer and set its role (pc, spare-server, oracle)
    Name {
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        role: Option<String>,
    },
    /// Share an extra folder under a name, e.g. --add backups=/srv/backups
    Root {
        #[arg(long)]
        add: Option<String>,
    },
}

fn read_code(path: &Path) -> Result<String> {
    if path.as_os_str() == "-" {
        let mut s = String::new();
        std::io::stdin().read_to_string(&mut s)?;
        Ok(s)
    } else {
        Ok(fs::read_to_string(path)?)
    }
}

pub fn run(home: PathBuf, action: Action, json_out: bool) -> Result<()> {
    let print = |v: &Value| {
        if json_out {
            println!("{}", serde_json::to_string_pretty(v).unwrap_or_default());
        } else {
            plain(v);
        }
    };
    let opts_for = |stop: Option<u64>| TransferOpts { stop_after: stop, quiet: json_out, ..Default::default() };
    let v = match action {
        Action::Guides { yes, workspace, show } => {
            if show { print!("{}", crate::agent_guides::guide_text()); return Ok(()); }
            crate::agent_guides::install(&home, workspace.as_deref(), yes)?
        }
        Action::List => list(&home),
        Action::Preflight => preflight(&home),
        Action::SleepCheck => sleep_check(),
        Action::Options => options(),
        Action::Setup { yes, port } => setup_server(&home, yes, port)?,
        Action::RemoveSetup { yes } => {
            if !yes { return Err(E::msg("Add --yes to remove the startup service.")); }
            remove_server(&home)?
        }
        Action::LinkCode { rotate } => link_code(&home, rotate)?,
        Action::Add { name, code_file, kind, url } => add_peer(&home, &name, &read_code(&code_file)?, &kind, url.as_deref())?,
        Action::Forget { name } => {
            let mut l = peers(&home);
            l.retain(|p| !p.name.eq_ignore_ascii_case(&name));
            save_peers(&home, &l)?;
            json!({"ok": true, "forgot": name})
        }
        Action::Send { to, from, dest, stop_after_bytes } => {
            let d = dest.unwrap_or_else(|| format!("received/{}", Path::new(from.split_once(':').map(|x| x.1).unwrap_or(&from)).file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default()));
            let r = send(&home, &to, &from, &d, &opts_for(stop_after_bytes))?;
            json!({"ok": true, "sent_to": to, "destination": d, "report": r})
        }
        Action::Pull { from, path, dest, stop_after_bytes } => {
            let d = dest.unwrap_or_else(|| "received".into());
            let r = pull(&home, &from, &path, &d, &opts_for(stop_after_bytes))?;
            json!({"ok": true, "pulled_from": from, "saved_to": d, "report": r})
        }
        Action::Sync { with, local, remote, mode, conflicts } => sync(&home, &with, &local, &remote, &mode, &conflicts, &opts_for(None))?,
        Action::Backup { from, folder } => backup(&home, &from, &folder, &opts_for(None))?,
        Action::Files { on, path } => {
            let p = peer(&home, &on)?;
            Client::new(&p)?.list(&path, false)?
        }
        Action::Control { on, action } => {
            let p = peer(&home, &on)?;
            Client::new(&p)?.post("/api/servers/link/control", json!({"action": action}))?
        }
        Action::AllowRender { state } => set_render(&home, &state)?,
        Action::Render { scene, script, output, engine, to, local_cpu } => {
            render_cli(&home, scene, script, &output, engine, to.as_deref(), local_cpu)?
        }
        Action::AllowControl { state } => {
            let mut n = node(&home)?;
            n.allow_control = state == "on";
            save_node(&home, &n)?;
            json!({"ok": true, "allow_control": n.allow_control})
        }
        Action::Name { name, role } => {
            let mut n = node(&home)?;
            if let Some(x) = name { n.name = x; }
            if let Some(x) = role { n.role = x; }
            save_node(&home, &n)?;
            json!({"ok": true, "name": n.name, "role": n.role})
        }
        Action::Root { add } => {
            let mut n = node(&home)?;
            if let Some(a) = add {
                let (k, v) = a.split_once('=').ok_or_else(|| E::msg("Use --add name=/folder"))?;
                let p = fs::canonicalize(v)?;
                n.roots.insert(k.to_string(), p.to_string_lossy().to_string());
                save_node(&home, &n)?;
            }
            json!({"ok": true, "roots": roots(&home, &n).keys().cloned().collect::<Vec<_>>()})
        }
    };
    print(&v);
    Ok(())
}

fn plain(v: &Value) {
    if let Some(opts) = v["options"].as_array() {
        println!("Where to run your always-on OSminiAI server (your own computers first):");
        for o in opts {
            println!("{}. {} [{}]\n   Card: {}\n   Billing: {}\n   How long: {}\n   How: {}", o["order"], o["name"].as_str().unwrap_or(""), o["group"].as_str().unwrap_or(""), o["card"].as_str().unwrap_or(""), o["billing"].as_str().unwrap_or(""), o["duration"].as_str().unwrap_or(""), o["how"].as_str().unwrap_or(""));
        }
        println!("{}", v["note"].as_str().unwrap_or(""));
        return;
    }
    if let Some(servers) = v["servers"].as_array() {
        println!("This computer: {} ({})", v["this_computer"]["name"].as_str().unwrap_or(""), v["this_computer"]["role"].as_str().unwrap_or(""));
        if servers.is_empty() {
            println!("No servers connected yet. Use 'osminiai servers link-code' on the server and 'osminiai servers add' here.");
        }
        for s in servers {
            println!("- {}: {} ({})", s["name"].as_str().unwrap_or(""), if s["online"] == true { "online" } else { "offline" }, s["url"].as_str().unwrap_or(""));
        }
        return;
    }
    if v.get("sleep_may_be_on").is_some() {
        println!("{}", v["message"].as_str().unwrap_or(""));
        if v["sleep_may_be_on"] != false {
            for h in v["how_to_turn_off"].as_array().cloned().unwrap_or_default() {
                println!("  - {}", h.as_str().unwrap_or(""));
            }
        }
        return;
    }
    println!("{}", serde_json::to_string_pretty(v).unwrap_or_default());
}

#[cfg(test)]
mod render_route_tests {
    use super::*;

    #[test]
    fn gpu_pc_with_blender_keeps_its_own_renders() {
        assert!(!should_route_render_remotely(false, false, true, true, true));
        assert!(should_route_render_remotely(true, false, true, true, true));
    }

    #[test]
    fn no_gpu_or_no_blender_routes_when_a_peer_is_linked() {
        assert!(should_route_render_remotely(false, false, true, false, true));
        assert!(should_route_render_remotely(false, false, false, true, true));
        assert!(!should_route_render_remotely(false, true, true, false, true));
        assert!(!should_route_render_remotely(false, false, true, false, false));
    }

    #[test]
    fn render_paths_cannot_escape_the_job_folder() {
        for bad in ["../x.blend", "/etc/passwd", "a/../../b", "C:bad", "foo:bar"] {
            assert!(render_path(bad).is_err(), "{bad}");
        }
        assert!(render_path("scene.blend").is_ok());
    }
}
