use super::{redact, secrets, Settings, E, LIMIT};
use rusqlite::{params, Connection, OptionalExtension, Result, TransactionBehavior};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{fs, io::Read, path::Path, time::UNIX_EPOCH};
use walkdir::{DirEntry, WalkDir};

const MAX_BYTES: u64 = 1024 * 1024;

#[derive(Serialize)]
pub(super) struct Hit {
    path: String,
    snippet: String,
}

#[derive(Default)]
pub(super) struct Snapshot {
    pub recent: Vec<(String, i64)>,
    pub results: Vec<Hit>,
}

fn skipped_component(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name == ".osminiai"
        || name.ends_with(".webview2")
        || name == "osminibrowser"
        || matches!(
            name.as_str(),
            "ebwebview"
                | "osminiai.exe"
                | "osminiai-desktop"
                | "osminiai-desktop.exe"
                | "osminiai-tailnet"
                | "osminiai-tailnet.exe"
        )
}

fn inside_skipped(path: &Path) -> bool {
    path.components().any(|part| {
        part.as_os_str()
            .to_str()
            .is_some_and(skipped_component)
    })
}

fn allowed(entry: &DirEntry) -> bool {
    if let Some(name) = entry.file_name().to_str() {
        if skipped_component(name) {
            return false;
        }
        if entry.file_type().is_file() && name.eq_ignore_ascii_case("osminiai") {
            return false;
        }
    }
    if entry.path_is_symlink() {
        return false;
    }
    let Some(name) = entry.file_name().to_str() else {
        return false;
    };
    let name = name.to_ascii_lowercase();
    if entry.file_type().is_dir() {
        return !name.starts_with(".secrets")
            && !matches!(
                name.as_str(),
                ".git" | "node_modules" | "target" | ".cache" | ".hg" | ".svn" | "private-secrets"
            );
    }
    entry.file_type().is_file()
        && !name.starts_with(".env")
        && name != "connection.json"
        && ![
            "secret",
            "token",
            "credential",
            "password",
            "passwd",
            "key",
            "id_rsa",
            "id_ed25519",
        ]
        .iter()
        .any(|part| name.contains(part))
        && !matches!(
            name.rsplit_once('.').map(|(_, ext)| ext),
            Some("pem" | "p12" | "pfx" | "kdbx" | "jks" | "crt" | "der")
        )
}

fn read_text(path: &Path, size: u64) -> Option<String> {
    let mut bytes = Vec::with_capacity(size as usize);
    fs::File::open(path)
        .ok()?
        .take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 != size || bytes[..bytes.len().min(8192)].contains(&0) {
        return None;
    }
    String::from_utf8(bytes).ok()
}

fn labelled(folder: &Path, rel: &str) -> String {
    let label = folder
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("root");
    format!("{label}/{rel}")
}

fn visit(db: &Connection, store: &secrets::Store, folder: &Path, entry: &DirEntry) -> Result<()> {
    let path = entry.path();
    let Ok(canonical) = dunce::canonicalize(path) else {
        return Ok(());
    };
    if !canonical.starts_with(folder) || canonical != path {
        return Ok(());
    }
    let Ok(meta) = canonical.symlink_metadata() else {
        return Ok(());
    };
    let size = meta.len();
    if !meta.is_file() || size > MAX_BYTES {
        return Ok(());
    }
    let Ok(modified) = meta.modified() else {
        return Ok(());
    };
    let ns = match modified.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_nanos() as i128,
        Err(e) => -(e.duration().as_nanos() as i128),
    };
    let Ok(mtime) = i64::try_from(ns) else {
        return Ok(());
    };
    let Some(rel) = path.strip_prefix(folder).ok().and_then(Path::to_str) else {
        return Ok(());
    };
    #[cfg(windows)]
    let rel = &*rel.replace('\\', "/");
    let root = folder.to_string_lossy();
    let old = db
        .prepare_cached("SELECT id,mtime_ns,size,hash FROM files WHERE folder=? AND rel=?")?
        .query_row(params![root, rel], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, u64>(2)?,
                r.get::<_, String>(3)?,
            ))
        })
        .optional()?;
    let id = match old {
        Some((id, time, len, _)) if (time, len) == (mtime, size) => id,
        _ => {
            let Some(text) = read_text(&canonical, size) else {
                return Ok(());
            };
            let hash = format!("{:x}", Sha256::digest(text.as_bytes()));
            let id: i64 = db.prepare_cached("INSERT INTO files(folder,rel,mtime_ns,size,hash) VALUES(?,?,?,?,?)
                ON CONFLICT(folder,rel) DO UPDATE SET mtime_ns=excluded.mtime_ns,size=excluded.size,hash=excluded.hash RETURNING id")?
                .query_row(params![root,rel,mtime,size,hash], |r| r.get(0))?;
            if !matches!(old, Some((_,_,_,previous)) if previous == hash) {
                // Scrub before FTS can split a credential across highlights or snippet boundaries.
                db.prepare_cached("INSERT OR REPLACE INTO docs(rowid,content,path) VALUES(?,?,?)")?
                    .execute(params![
                        id,
                        redact(store, &text),
                        redact(store, &labelled(folder, rel))
                    ])?;
            }
            id
        }
    };
    db.prepare_cached("INSERT OR IGNORE INTO seen VALUES(?)")?
        .execute([id])?;
    Ok(())
}

fn search(db: &Connection, words: &str, store: &secrets::Store) -> Result<Vec<Hit>> {
    let query = words
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .map(|s| format!("\"{s}\""))
        .collect::<Vec<_>>()
        .join(" OR ");
    if query.is_empty() {
        return Ok(Vec::new());
    }
    let mut stmt = db.prepare(
        "SELECT path, snippet(docs,0,'[',']',' … ',30) FROM docs
        WHERE docs MATCH ? ORDER BY bm25(docs), rowid LIMIT 5",
    )?;
    let hits = stmt.query_map([query], |r| {
        let snippet: String = r.get(1)?;
        Ok(Hit {
            path: r.get(0)?,
            // A single unbroken token can be as long as the entire file.
            snippet: redact(store, &snippet).chars().take(512).collect(),
        })
    })?;
    hits.collect()
}

fn refresh(
    db: &mut Connection,
    team: &Path,
    settings: &Settings,
    store: &secrets::Store,
    fingerprint: &[u8],
    words: Option<&str>,
) -> Result<Snapshot> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS files(id INTEGER PRIMARY KEY, folder TEXT, rel TEXT,
        mtime_ns INTEGER, size INTEGER, hash TEXT, UNIQUE(folder,rel));
        CREATE VIRTUAL TABLE IF NOT EXISTS docs USING fts5(content,path);
        CREATE TABLE IF NOT EXISTS scrubber(fingerprint BLOB);
        CREATE TEMP TABLE seen(id INTEGER PRIMARY KEY);",
    )?;
    // A newly saved secret must also disappear from otherwise unchanged documents.
    if !tx
        .prepare("SELECT 1 FROM scrubber WHERE fingerprint=?")?
        .exists([fingerprint])?
    {
        tx.execute_batch("DELETE FROM docs; DELETE FROM files; DELETE FROM scrubber;")?;
        tx.execute("INSERT INTO scrubber VALUES(?)", [fingerprint])?;
    }
    for folder in &settings.folders {
        // Settings store canonical paths. Never accept a replacement link, even at the root.
        if dunce::canonicalize(folder).as_ref().ok() != Some(folder) || folder.starts_with(team) {
            continue;
        }
        if inside_skipped(folder) {
            continue;
        }
        let entries = WalkDir::new(folder)
            .follow_links(false)
            .follow_root_links(false)
            .into_iter()
            .filter_entry(|e| e.path() != team && allowed(e));
        for entry in entries.flatten().filter(|e| e.file_type().is_file()) {
            if inside_skipped(entry.path()) {
                continue;
            }
            visit(&tx, store, folder, &entry)?;
        }
    }
    // Only rows positively validated on this walk survive, including after folder removal.
    tx.execute_batch(
        "DELETE FROM docs WHERE rowid IN (SELECT id FROM files WHERE id NOT IN seen);
        DELETE FROM files WHERE id NOT IN seen;",
    )?;
    let recent = tx
        .prepare("SELECT folder,rel,mtime_ns FROM files ORDER BY mtime_ns DESC,folder,rel LIMIT ?")?
        .query_map([LIMIT / 5], |r| {
            let rel: String = r.get(1)?;
            let path = if settings.folders.len() > 1 {
                labelled(Path::new(&r.get::<_, String>(0)?), &rel)
            } else {
                rel
            };
            Ok((redact(store, &path), r.get(2)?))
        })?
        .collect::<Result<_>>()?;
    let results = search(&tx, words.unwrap_or_default(), store)?;
    tx.commit()?;
    Ok(Snapshot { recent, results })
}

pub(super) fn snapshot(
    home: &Path,
    settings: &Settings,
    store: &secrets::Store,
    words: Option<&str>,
) -> crate::Result<Snapshot> {
    if !settings.shared() {
        return Ok(Snapshot::default());
    }
    let team = home.join("team");
    fs::create_dir_all(&team)?;
    let team = dunce::canonicalize(team)?;
    let mut fingerprint = Sha256::new();
    fingerprint.update(b"context-redaction-v2\0");
    fingerprint.update(serde_json::to_vec(store)?);
    let fingerprint = fingerprint.finalize();
    Connection::open(team.join("context-index.sqlite"))
        .and_then(|mut db| refresh(&mut db, &team, settings, store, &fingerprint, words))
        .map_err(|e| E::msg(format!("context index: {e}")))
}
