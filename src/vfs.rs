use crate::error::{OsMiniError, Result};
use globset::Glob;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use walkdir::WalkDir;

const MAX_READ_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileStat {
    pub path: String,
    pub is_dir: bool,
    pub is_file: bool,
    pub size: u64,
    pub modified_ms: u64,
    pub hash: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SnapshotMeta {
    pub id: String,
    pub name: String,
    pub created_ms: u64,
    pub file_count: usize,
    pub total_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SnapshotManifest {
    meta: SnapshotMeta,
    files: BTreeMap<String, SnapshotFile>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct SnapshotFile {
    hash: String,
    size: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiffEntry {
    pub path: String,
    pub kind: String,
    pub detail: String,
}

#[derive(Debug, Clone)]
struct IndexEntry {
    hash: String,
    size: u64,
    mtime_ns: u128,
}

#[derive(Debug)]
struct VfsInner {
    workspace: PathBuf,
    blobs: PathBuf,
    snapshots: PathBuf,
    state: Mutex<VfsState>,
}

#[derive(Debug, Default)]
struct VfsState {
    index: BTreeMap<String, IndexEntry>,
    blob_cache: HashMap<String, Arc<Vec<u8>>>,
    manifests: HashMap<String, Arc<SnapshotManifest>>,
}

#[derive(Debug, Clone)]
pub struct Vfs {
    inner: Arc<VfsInner>,
}

impl Vfs {
    pub fn open(root: impl AsRef<Path>) -> Result<Self> {
        let root = root.as_ref();
        let workspace = root.join("workspace");
        let blobs = root.join("blobs");
        let snapshots = root.join("snapshots");
        fs::create_dir_all(&workspace)?;
        fs::create_dir_all(&blobs)?;
        fs::create_dir_all(&snapshots)?;
        let vfs = Self {
            inner: Arc::new(VfsInner {
                workspace,
                blobs,
                snapshots,
                state: Mutex::new(VfsState::default()),
            }),
        };
        vfs.refresh_index()?;
        vfs.load_manifests_from_disk()?;
        Ok(vfs)
    }

    pub fn workspace(&self) -> &Path {
        &self.inner.workspace
    }

    pub fn read(&self, path: &str) -> Result<Vec<u8>> {
        let resolved = self.resolve_existing(path)?;
        let meta = fs::metadata(&resolved)?;
        if meta.is_dir() {
            return Err(OsMiniError::Invalid(format!("{path} is a directory")));
        }
        if meta.len() > MAX_READ_BYTES {
            return Err(OsMiniError::Limit(format!(
                "file exceeds {MAX_READ_BYTES} byte read cap"
            )));
        }
        Ok(fs::read(resolved)?)
    }

    pub fn read_to_string(&self, path: &str) -> Result<String> {
        let bytes = self.read(path)?;
        String::from_utf8(bytes).map_err(|e| OsMiniError::Invalid(e.to_string()))
    }

    pub fn write(&self, path: &str, data: &[u8]) -> Result<()> {
        let resolved = self.resolve_for_write(path)?;
        if let Some(parent) = resolved.parent() {
            fs::create_dir_all(parent)?;
        }
        let hash = self.cache_blob(data);
        write_workspace_file(&resolved, data)?;
        let rel = self.rel_string(&resolved)?;
        let mut state = self.inner.state.lock();
        state
            .index
            .insert(rel, index_entry(&resolved, hash, data.len() as u64)?);
        Ok(())
    }

    pub fn append(&self, path: &str, data: &[u8]) -> Result<()> {
        let resolved = self.resolve_for_write(path)?;
        if let Some(parent) = resolved.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut current = if resolved.exists() {
            self.ensure_inside(&resolved)?;
            fs::read(&resolved)?
        } else {
            Vec::new()
        };
        current.extend_from_slice(data);
        let hash = self.cache_blob(&current);
        write_workspace_file(&resolved, &current)?;
        let rel = self.rel_string(&resolved)?;
        let mut state = self.inner.state.lock();
        state
            .index
            .insert(rel, index_entry(&resolved, hash, current.len() as u64)?);
        Ok(())
    }

    pub fn delete(&self, path: &str) -> Result<()> {
        let resolved = self.resolve_existing(path)?;
        if resolved == self.inner.workspace {
            return Err(OsMiniError::Permission(
                "cannot delete workspace root".into(),
            ));
        }
        let meta = fs::symlink_metadata(&resolved)?;
        let rel = self.rel_string(&resolved)?;
        if meta.is_dir() {
            fs::remove_dir_all(&resolved)?;
            let prefix = format!("{rel}/");
            let mut state = self.inner.state.lock();
            state
                .index
                .retain(|key, _| key != &rel && !key.starts_with(&prefix));
        } else {
            fs::remove_file(&resolved)?;
            self.inner.state.lock().index.remove(&rel);
        }
        Ok(())
    }

    pub fn list(&self, path: &str) -> Result<Vec<FileStat>> {
        let resolved = if path.is_empty() || path == "." || path == "/" {
            self.inner.workspace.clone()
        } else {
            self.resolve_existing(path)?
        };
        if !resolved.is_dir() {
            return Err(OsMiniError::Invalid(format!("{path} is not a directory")));
        }
        let mut entries = Vec::new();
        for entry in fs::read_dir(&resolved)? {
            let entry = entry?;
            let rel = self.rel_string(&entry.path())?;
            entries.push(self.stat_path(&entry.path(), &rel)?);
        }
        entries.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(entries)
    }

    pub fn glob(&self, pattern: &str) -> Result<Vec<String>> {
        let matcher = Glob::new(pattern)?.compile_matcher();
        let mut hits = Vec::new();
        for entry in WalkDir::new(&self.inner.workspace)
            .into_iter()
            .filter_map(|e| e.ok())
        {
            if entry.path() == self.inner.workspace {
                continue;
            }
            let rel = self.rel_string(entry.path())?;
            if matcher.is_match(&rel)
                || matcher.is_match(entry.file_name().to_string_lossy().as_ref())
            {
                hits.push(rel);
            }
        }
        hits.sort();
        Ok(hits)
    }

    pub fn search(&self, pattern: &str, query: Option<&str>) -> Result<Vec<DiffEntry>> {
        let paths = if pattern.is_empty() || pattern == "*" || pattern == "**" {
            self.glob("**")?
        } else {
            self.glob(pattern)?
        };
        let mut hits = Vec::new();
        for path in paths {
            let resolved = self.resolve_existing(&path)?;
            if !resolved.is_file() {
                continue;
            }
            if let Some(q) = query {
                let Ok(text) = fs::read_to_string(&resolved) else {
                    continue;
                };
                if text.contains(q) {
                    hits.push(DiffEntry {
                        path,
                        kind: "match".into(),
                        detail: q.to_string(),
                    });
                }
            } else {
                hits.push(DiffEntry {
                    path,
                    kind: "file".into(),
                    detail: String::new(),
                });
            }
        }
        Ok(hits)
    }

    pub fn stat(&self, path: &str) -> Result<FileStat> {
        let resolved = if path.is_empty() || path == "." || path == "/" {
            self.inner.workspace.clone()
        } else {
            self.resolve_existing(path)?
        };
        let rel = if resolved == self.inner.workspace {
            ".".into()
        } else {
            self.rel_string(&resolved)?
        };
        self.stat_path(&resolved, &rel)
    }

    pub fn diff_files(&self, left: &str, right: &str) -> Result<String> {
        let a = self.read_to_string(left).unwrap_or_default();
        let b = self.read_to_string(right).unwrap_or_default();
        Ok(unified_diff(left, &a, right, &b))
    }

    pub fn snapshot_create(&self, name: Option<&str>) -> Result<SnapshotMeta> {
        self.refresh_index()?;
        let created_ms = now_ms();
        let id = format!(
            "snap-{created_ms}-{}",
            &uuid::Uuid::new_v4().to_string()[..8]
        );
        let files = {
            let state = self.inner.state.lock();
            state
                .index
                .iter()
                .map(|(path, entry)| {
                    (
                        path.clone(),
                        SnapshotFile {
                            hash: entry.hash.clone(),
                            size: entry.size,
                        },
                    )
                })
                .collect::<BTreeMap<_, _>>()
        };
        let total_bytes = files.values().map(|f| f.size).sum();
        let meta = SnapshotMeta {
            id: id.clone(),
            name: name.unwrap_or(&id).to_string(),
            created_ms,
            file_count: files.len(),
            total_bytes,
        };
        let manifest = Arc::new(SnapshotManifest {
            meta: meta.clone(),
            files,
        });
        self.persist_manifest_blobs(&manifest.files)?;
        let path = self.inner.snapshots.join(format!("{id}.json"));
        fs::write(path, serde_json::to_vec(&*manifest)?)?;
        if let Some(name) = name {
            let alias = self
                .inner
                .snapshots
                .join(format!("name-{}.txt", sanitize_name(name)));
            fs::write(alias, id.as_bytes())?;
        }
        let mut state = self.inner.state.lock();
        state.manifests.insert(id, manifest.clone());
        if let Some(name) = name {
            state.manifests.insert(name.to_string(), manifest);
        }
        Ok(meta)
    }

    pub fn snapshot_list(&self) -> Result<Vec<SnapshotMeta>> {
        self.load_manifests_from_disk()?;
        let state = self.inner.state.lock();
        let mut seen = BTreeSet::new();
        let mut out = Vec::new();
        for manifest in state.manifests.values() {
            if seen.insert(manifest.meta.id.clone()) {
                out.push(manifest.meta.clone());
            }
        }
        out.sort_by(|a, b| a.created_ms.cmp(&b.created_ms));
        Ok(out)
    }

    pub fn snapshot_diff(&self, left: &str, right: &str) -> Result<Vec<DiffEntry>> {
        let a = self.load_snapshot(left)?;
        let b = if right == "WORKSPACE" || right == "." {
            self.workspace_manifest()?
        } else {
            self.load_snapshot(right)?.files.clone()
        };
        Ok(diff_maps(&a.files, &b, |hash| self.read_blob(hash).ok()))
    }

    pub fn snapshot_rollback(&self, id: &str) -> Result<SnapshotMeta> {
        self.refresh_index()?;
        let manifest = self.load_snapshot(id)?;
        let current = {
            let state = self.inner.state.lock();
            state
                .index
                .iter()
                .map(|(path, entry)| {
                    (
                        path.clone(),
                        SnapshotFile {
                            hash: entry.hash.clone(),
                            size: entry.size,
                        },
                    )
                })
                .collect::<BTreeMap<_, _>>()
        };

        for path in current.keys() {
            if !manifest.files.contains_key(path) {
                let resolved = self.inner.workspace.join(path);
                if resolved.exists() {
                    if resolved.is_dir() {
                        fs::remove_dir_all(&resolved)?;
                    } else {
                        fs::remove_file(&resolved)?;
                    }
                }
            }
        }

        for (path, file) in &manifest.files {
            let unchanged = current
                .get(path)
                .map(|cur| cur.hash == file.hash)
                .unwrap_or(false);
            if unchanged {
                continue;
            }
            let resolved = self.inner.workspace.join(path);
            if let Some(parent) = resolved.parent() {
                fs::create_dir_all(parent)?;
            }
            self.restore_blob(&file.hash, &resolved)?;
        }
        self.remove_empty_dirs()?;
        self.reindex_from_snapshot(&manifest.files)?;
        Ok(manifest.meta.clone())
    }

    fn workspace_manifest(&self) -> Result<BTreeMap<String, SnapshotFile>> {
        self.refresh_index()?;
        let state = self.inner.state.lock();
        Ok(state
            .index
            .iter()
            .map(|(path, entry)| {
                (
                    path.clone(),
                    SnapshotFile {
                        hash: entry.hash.clone(),
                        size: entry.size,
                    },
                )
            })
            .collect())
    }

    fn refresh_index(&self) -> Result<()> {
        let mut seen = BTreeSet::new();
        let mut updates = Vec::new();
        for entry in WalkDir::new(&self.inner.workspace)
            .into_iter()
            .filter_map(|e| e.ok())
        {
            if !entry.file_type().is_file() {
                continue;
            }
            if is_temp_name(entry.file_name()) {
                continue;
            }
            let rel = self.rel_string(entry.path())?;
            seen.insert(rel.clone());
            let meta = entry.metadata()?;
            let size = meta.len();
            let mtime_ns = mtime_ns(&meta);
            let cached = {
                let state = self.inner.state.lock();
                state.index.get(&rel).cloned()
            };
            if let Some(cached) = cached {
                if cached.size == size && cached.mtime_ns == mtime_ns {
                    continue;
                }
            }
            let data = fs::read(entry.path())?;
            let hash = self.cache_blob(&data);
            updates.push((
                rel,
                IndexEntry {
                    hash,
                    size,
                    mtime_ns,
                },
            ));
        }
        let mut state = self.inner.state.lock();
        state.index.retain(|path, _| seen.contains(path));
        for (path, entry) in updates {
            state.index.insert(path, entry);
        }
        Ok(())
    }

    fn load_manifests_from_disk(&self) -> Result<()> {
        for entry in fs::read_dir(&self.inner.snapshots)? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("json") {
                continue;
            }
            let manifest: SnapshotManifest = serde_json::from_slice(&fs::read(&path)?)?;
            let mut state = self.inner.state.lock();
            state
                .manifests
                .entry(manifest.meta.id.clone())
                .or_insert_with(|| Arc::new(manifest));
        }
        Ok(())
    }

    fn load_snapshot(&self, id_or_name: &str) -> Result<Arc<SnapshotManifest>> {
        {
            let state = self.inner.state.lock();
            if let Some(manifest) = state.manifests.get(id_or_name) {
                return Ok(manifest.clone());
            }
        }
        let direct = self.inner.snapshots.join(format!("{id_or_name}.json"));
        if direct.exists() {
            let manifest: SnapshotManifest = serde_json::from_slice(&fs::read(direct)?)?;
            let arc = Arc::new(manifest);
            self.inner
                .state
                .lock()
                .manifests
                .insert(id_or_name.to_string(), arc.clone());
            return Ok(arc);
        }
        let alias = self
            .inner
            .snapshots
            .join(format!("name-{}.txt", sanitize_name(id_or_name)));
        if alias.exists() {
            let id = fs::read_to_string(alias)?;
            return self.load_snapshot(id.trim());
        }
        for meta in self.snapshot_list()? {
            if meta.name == id_or_name || meta.id == id_or_name {
                return self.load_snapshot(&meta.id);
            }
        }
        Err(OsMiniError::NotFound(format!("snapshot {id_or_name}")))
    }

    fn cache_blob(&self, data: &[u8]) -> String {
        let hash = sha256_hex(data);
        let mut state = self.inner.state.lock();
        state
            .blob_cache
            .entry(hash.clone())
            .or_insert_with(|| Arc::new(data.to_vec()));
        hash
    }

    fn persist_manifest_blobs(&self, files: &BTreeMap<String, SnapshotFile>) -> Result<()> {
        for (path, file) in files {
            let blob_path = self.inner.blobs.join(&file.hash);
            if blob_path.exists() {
                continue;
            }
            let data = if let Some(cached) = self.inner.state.lock().blob_cache.get(&file.hash) {
                (**cached).clone()
            } else {
                let bytes = fs::read(self.inner.workspace.join(path))?;
                let hash = self.cache_blob(&bytes);
                if hash != file.hash {
                    return Err(OsMiniError::Invalid(format!(
                        "workspace file {path} changed while snapshotting"
                    )));
                }
                bytes
            };
            if !blob_path.exists() {
                fs::write(&blob_path, data)?;
            }
        }
        Ok(())
    }

    fn read_blob(&self, hash: &str) -> Result<Vec<u8>> {
        if let Some(cached) = self.inner.state.lock().blob_cache.get(hash) {
            return Ok((**cached).clone());
        }
        let path = self.inner.blobs.join(hash);
        if !path.exists() {
            return Err(OsMiniError::NotFound(format!("blob {hash}")));
        }
        let data = fs::read(path)?;
        self.inner
            .state
            .lock()
            .blob_cache
            .insert(hash.to_string(), Arc::new(data.clone()));
        Ok(data)
    }

    fn restore_blob(&self, hash: &str, dest: &Path) -> Result<()> {
        let blob_path = self.inner.blobs.join(hash);
        if !blob_path.exists() {
            let data = self.read_blob(hash)?;
            fs::write(&blob_path, &data)?;
        }
        if dest.exists() {
            fs::remove_file(dest)?;
        }
        // Copy into a fresh workspace file so later in-place writes cannot mutate the blob.
        fs::copy(&blob_path, dest)?;
        Ok(())
    }

    fn stat_path(&self, path: &Path, rel: &str) -> Result<FileStat> {
        let meta = fs::symlink_metadata(path)?;
        let modified_ms = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let hash = if meta.is_file() {
            let cached = self.inner.state.lock().index.get(rel).cloned();
            if let Some(entry) = cached {
                if entry.size == meta.len() && entry.mtime_ns == mtime_ns(&meta) {
                    Some(entry.hash)
                } else {
                    Some(sha256_hex(&fs::read(path)?))
                }
            } else {
                Some(sha256_hex(&fs::read(path)?))
            }
        } else {
            None
        };
        Ok(FileStat {
            path: rel.to_string(),
            is_dir: meta.is_dir(),
            is_file: meta.is_file(),
            size: meta.len(),
            modified_ms,
            hash,
        })
    }

    fn resolve_existing(&self, path: &str) -> Result<PathBuf> {
        let joined = self.join_sanitized(path)?;
        if !joined.exists() {
            return Err(OsMiniError::NotFound(path.to_string()));
        }
        self.ensure_inside(&joined)?;
        Ok(joined)
    }

    fn resolve_for_write(&self, path: &str) -> Result<PathBuf> {
        let joined = self.join_sanitized(path)?;
        if joined.exists() {
            self.ensure_inside(&joined)?;
        } else if let Some(parent) = joined.parent() {
            if parent.exists() {
                self.ensure_inside(parent)?;
            }
        }
        Ok(joined)
    }

    fn join_sanitized(&self, path: &str) -> Result<PathBuf> {
        let rel = sanitize_rel(path)?;
        Ok(self.inner.workspace.join(rel))
    }

    fn ensure_inside(&self, path: &Path) -> Result<()> {
        let root = fs::canonicalize(&self.inner.workspace)
            .unwrap_or_else(|_| self.inner.workspace.clone());
        let canon = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        if !canon.starts_with(&root) {
            return Err(OsMiniError::PathEscape(path.display().to_string()));
        }
        Ok(())
    }

    fn rel_string(&self, path: &Path) -> Result<String> {
        let rel = path
            .strip_prefix(&self.inner.workspace)
            .map_err(|_| OsMiniError::PathEscape(path.display().to_string()))?;
        Ok(rel.to_string_lossy().replace('\\', "/"))
    }

    fn reindex_from_snapshot(&self, files: &BTreeMap<String, SnapshotFile>) -> Result<()> {
        let mut next = BTreeMap::new();
        for (path, file) in files {
            let resolved = self.inner.workspace.join(path);
            if !resolved.is_file() {
                continue;
            }
            next.insert(
                path.clone(),
                index_entry(&resolved, file.hash.clone(), file.size)?,
            );
        }
        self.inner.state.lock().index = next;
        Ok(())
    }

    fn remove_empty_dirs(&self) -> Result<()> {
        let mut dirs: Vec<PathBuf> = WalkDir::new(&self.inner.workspace)
            .into_iter()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_type().is_dir() && e.path() != self.inner.workspace)
            .map(|e| e.path().to_path_buf())
            .collect();
        dirs.sort_by_key(|p| std::cmp::Reverse(p.components().count()));
        for dir in dirs {
            if fs::read_dir(&dir)?.next().is_none() {
                let _ = fs::remove_dir(&dir);
            }
        }
        Ok(())
    }
}

fn write_workspace_file(path: &Path, data: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, data)?;
    Ok(())
}

fn is_temp_name(name: &std::ffi::OsStr) -> bool {
    name.to_string_lossy().ends_with(".osminiai-tmp")
}

fn index_entry(path: &Path, hash: String, size: u64) -> Result<IndexEntry> {
    let meta = fs::metadata(path)?;
    Ok(IndexEntry {
        hash,
        size,
        mtime_ns: mtime_ns(&meta),
    })
}

fn mtime_ns(meta: &fs::Metadata) -> u128 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

pub fn sanitize_rel(path: &str) -> Result<PathBuf> {
    if path.contains('\0') {
        return Err(OsMiniError::PathEscape(path.to_string()));
    }
    let trimmed = path.trim();
    if trimmed.is_empty() || trimmed == "." || trimmed == "/" {
        return Ok(PathBuf::new());
    }
    let candidate = Path::new(trimmed);
    if candidate.is_absolute() {
        return Err(OsMiniError::PathEscape(path.to_string()));
    }
    #[cfg(windows)]
    {
        if trimmed.starts_with('\\') || trimmed.chars().nth(1) == Some(':') {
            return Err(OsMiniError::PathEscape(path.to_string()));
        }
    }
    let mut out = PathBuf::new();
    for component in candidate.components() {
        match component {
            Component::Normal(part) => {
                let text = part.to_string_lossy();
                if text == ".." || text.contains('\0') {
                    return Err(OsMiniError::PathEscape(path.to_string()));
                }
                out.push(part);
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(OsMiniError::PathEscape(path.to_string()));
            }
        }
    }
    Ok(out)
}

fn sha256_hex(data: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hex::encode(hasher.finalize())
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn sanitize_name(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn diff_maps(
    left: &BTreeMap<String, SnapshotFile>,
    right: &BTreeMap<String, SnapshotFile>,
    blob: impl Fn(&str) -> Option<Vec<u8>>,
) -> Vec<DiffEntry> {
    let mut keys = BTreeSet::new();
    keys.extend(left.keys().cloned());
    keys.extend(right.keys().cloned());
    let mut out = Vec::new();
    for key in keys {
        match (left.get(&key), right.get(&key)) {
            (None, Some(_)) => out.push(DiffEntry {
                path: key,
                kind: "added".into(),
                detail: String::new(),
            }),
            (Some(_), None) => out.push(DiffEntry {
                path: key,
                kind: "removed".into(),
                detail: String::new(),
            }),
            (Some(a), Some(b)) if a.hash != b.hash => {
                let detail = match (blob(&a.hash), blob(&b.hash)) {
                    (Some(la), Some(lb)) => {
                        let sa = String::from_utf8_lossy(&la);
                        let sb = String::from_utf8_lossy(&lb);
                        unified_diff("left", &sa, "right", &sb)
                    }
                    _ => format!("{} -> {}", a.hash, b.hash),
                };
                out.push(DiffEntry {
                    path: key,
                    kind: "changed".into(),
                    detail,
                });
            }
            _ => {}
        }
    }
    out
}

pub fn unified_diff(left_name: &str, left: &str, right_name: &str, right: &str) -> String {
    let a: Vec<&str> = left.lines().collect();
    let b: Vec<&str> = right.lines().collect();
    let mut out = format!("--- {left_name}\n+++ {right_name}\n");
    let max = a.len().max(b.len());
    for i in 0..max {
        match (a.get(i), b.get(i)) {
            (Some(l), Some(r)) if l == r => out.push_str(&format!(" {l}\n")),
            (Some(l), Some(r)) => {
                out.push_str(&format!("-{l}\n"));
                out.push_str(&format!("+{r}\n"));
            }
            (Some(l), None) => out.push_str(&format!("-{l}\n")),
            (None, Some(r)) => out.push_str(&format!("+{r}\n")),
            (None, None) => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn vfs() -> (tempfile::TempDir, Vfs) {
        let dir = tempdir().unwrap();
        let vfs = Vfs::open(dir.path()).unwrap();
        (dir, vfs)
    }

    fn blob_files(vfs: &Vfs) -> usize {
        fs::read_dir(&vfs.inner.blobs)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.path().is_file() && !is_temp_name(&e.file_name()))
            .count()
    }

    #[test]
    fn crud_and_stat() {
        let (_d, vfs) = vfs();
        vfs.write("notes/hello.txt", b"hello").unwrap();
        vfs.append("notes/hello.txt", b" world").unwrap();
        assert_eq!(
            vfs.read_to_string("notes/hello.txt").unwrap(),
            "hello world"
        );
        let listed = vfs.list("notes").unwrap();
        assert_eq!(listed.len(), 1);
        let st = vfs.stat("notes/hello.txt").unwrap();
        assert!(st.is_file);
        assert_eq!(st.size, 11);
        vfs.delete("notes/hello.txt").unwrap();
        assert!(vfs.read("notes/hello.txt").is_err());
    }

    #[test]
    fn rejects_path_escape() {
        let (_d, vfs) = vfs();
        assert!(matches!(
            vfs.write("../escape.txt", b"nope"),
            Err(OsMiniError::PathEscape(_))
        ));
        assert!(matches!(
            vfs.read("/etc/passwd"),
            Err(OsMiniError::PathEscape(_))
        ));
        assert!(matches!(
            vfs.write("foo/../../etc/passwd", b"x"),
            Err(OsMiniError::PathEscape(_))
        ));
        assert!(sanitize_rel("..\\windows").is_err() || cfg!(unix));
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlink_escape() {
        let (dir, vfs) = vfs();
        let outside = dir.path().join("outside.txt");
        fs::write(&outside, b"secret").unwrap();
        std::os::unix::fs::symlink(&outside, vfs.workspace().join("link.txt")).unwrap();
        let err = vfs.read("link.txt").unwrap_err();
        assert!(matches!(err, OsMiniError::PathEscape(_)));
    }

    #[test]
    fn snapshot_diff_rollback() {
        let (_d, vfs) = vfs();
        vfs.write("a.txt", b"one").unwrap();
        let snap = vfs.snapshot_create(Some("base")).unwrap();
        vfs.write("a.txt", b"two").unwrap();
        vfs.write("b.txt", b"new").unwrap();
        let diff = vfs.snapshot_diff(&snap.id, "WORKSPACE").unwrap();
        assert!(diff
            .iter()
            .any(|d| d.path == "a.txt" && d.kind == "changed"));
        assert!(diff.iter().any(|d| d.path == "b.txt" && d.kind == "added"));
        vfs.snapshot_rollback("base").unwrap();
        assert_eq!(vfs.read_to_string("a.txt").unwrap(), "one");
        assert!(vfs.read("b.txt").is_err());
        assert_eq!(vfs.snapshot_list().unwrap().len(), 1);
    }

    #[test]
    fn snapshots_share_content_addressed_blobs() {
        let (_d, vfs) = vfs();
        vfs.write("a.txt", b"shared-bytes").unwrap();
        vfs.snapshot_create(Some("one")).unwrap();
        vfs.write("b.txt", b"shared-bytes").unwrap();
        vfs.snapshot_create(Some("two")).unwrap();
        assert_eq!(blob_files(&vfs), 1);
        let first = vfs.load_snapshot("one").unwrap();
        let second = vfs.load_snapshot("two").unwrap();
        assert_eq!(first.files["a.txt"].hash, second.files["b.txt"].hash);
        vfs.write("a.txt", b"changed").unwrap();
        vfs.snapshot_create(Some("three")).unwrap();
        assert_eq!(blob_files(&vfs), 2);
        vfs.snapshot_rollback("one").unwrap();
        assert_eq!(vfs.read("a.txt").unwrap(), b"shared-bytes");
        assert_eq!(blob_files(&vfs), 2);
        let shared = vfs.inner.state.lock();
        let hash = sha256_hex(b"shared-bytes");
        assert!(shared.blob_cache.contains_key(&hash));
    }

    #[cfg(unix)]
    #[test]
    fn rollback_rewrites_only_changed_files() {
        use std::os::unix::fs::MetadataExt;
        let (_d, vfs) = vfs();
        vfs.write("keep.txt", b"stable").unwrap();
        vfs.write("edit.txt", b"before").unwrap();
        vfs.write("gone-later.txt", b"present").unwrap();
        let snap = vfs.snapshot_create(Some("base")).unwrap();
        let keep_ino = fs::metadata(vfs.workspace().join("keep.txt"))
            .unwrap()
            .ino();
        vfs.write("edit.txt", b"after").unwrap();
        vfs.write("added.txt", b"new").unwrap();
        vfs.delete("gone-later.txt").unwrap();
        vfs.snapshot_rollback(&snap.id).unwrap();
        assert_eq!(vfs.read("edit.txt").unwrap(), b"before");
        assert_eq!(vfs.read("gone-later.txt").unwrap(), b"present");
        assert!(vfs.read("added.txt").is_err());
        let keep_ino_after = fs::metadata(vfs.workspace().join("keep.txt"))
            .unwrap()
            .ino();
        assert_eq!(keep_ino, keep_ino_after);
    }

    #[test]
    fn snapshot_observes_external_workspace_writes() {
        let (_d, vfs) = vfs();
        vfs.write("a.txt", b"one").unwrap();
        fs::write(vfs.workspace().join("a.txt"), b"external").unwrap();
        let snap = vfs.snapshot_create(Some("ext")).unwrap();
        vfs.write("a.txt", b"later").unwrap();
        vfs.snapshot_rollback(&snap.id).unwrap();
        assert_eq!(vfs.read("a.txt").unwrap(), b"external");
    }

    #[test]
    fn snapshot_blobs_survive_reopen() {
        let dir = tempdir().unwrap();
        let snap_id = {
            let vfs = Vfs::open(dir.path()).unwrap();
            vfs.write("a.txt", b"persist-me").unwrap();
            vfs.write("b.txt", b"persist-me").unwrap();
            let snap = vfs.snapshot_create(Some("disk")).unwrap();
            assert_eq!(blob_files(&vfs), 1);
            snap.id
        };
        let vfs = Vfs::open(dir.path()).unwrap();
        vfs.write("a.txt", b"changed").unwrap();
        vfs.write("c.txt", b"new").unwrap();
        vfs.snapshot_rollback(&snap_id).unwrap();
        assert_eq!(vfs.read("a.txt").unwrap(), b"persist-me");
        assert_eq!(vfs.read("b.txt").unwrap(), b"persist-me");
        assert!(vfs.read("c.txt").is_err());
        assert_eq!(blob_files(&vfs), 1);
    }

    #[test]
    fn glob_and_search() {
        let (_d, vfs) = vfs();
        vfs.write("src/main.rs", b"fn main() { println!(\"hi\"); }")
            .unwrap();
        vfs.write("readme.md", b"hello agents").unwrap();
        let hits = vfs.glob("**/*.rs").unwrap();
        assert!(hits.iter().any(|p| p.ends_with("main.rs")));
        let found = vfs.search("**", Some("agents")).unwrap();
        assert_eq!(found.len(), 1);
    }
}
