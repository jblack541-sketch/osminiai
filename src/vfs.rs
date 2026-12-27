use crate::error::{OsMiniError, Result};
use globset::Glob;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use walkdir::WalkDir;

const MAX_READ_BYTES: u64 = 16 * 1024 * 1024;
const MAX_INITIAL_READ_CAP: u64 = 16 * 1024 * 1024;
const PARALLEL_MIN_ITEMS: usize = 32;
const MAX_SNAPSHOT_THREADS: usize = 8;

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct BlobStamp {
    len: u64,
    modified: SystemTime,
    #[cfg(unix)]
    identity: (u64, u64, i64, i64),
}

impl BlobStamp {
    fn from_metadata(meta: fs::Metadata) -> Option<Self> {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        Some(Self {
            len: meta.len(),
            modified: meta.modified().ok()?,
            #[cfg(unix)]
            identity: (meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec()),
        })
    }
}

#[derive(Debug, Default)]
struct VfsState {
    index: BTreeMap<String, IndexEntry>,
    blob_stamps: HashMap<String, BlobStamp>,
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
        self.write_as(path, data, None)
    }

    pub(crate) fn write_as(&self, path: &str, data: &[u8], owner: Option<&str>) -> Result<()> {
        let gate = self.lease_gate()?;
        let _guard = gate.read()?;
        self.check_leases(Some(path), owner)?;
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
        self.append_as(path, data, None)
    }

    pub(crate) fn append_as(&self, path: &str, data: &[u8], owner: Option<&str>) -> Result<()> {
        let gate = self.lease_gate()?;
        let _guard = gate.read()?;
        self.check_leases(Some(path), owner)?;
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
        self.delete_as(path, None)
    }

    pub(crate) fn delete_as(&self, path: &str, owner: Option<&str>) -> Result<()> {
        let gate = self.lease_gate()?;
        let _guard = gate.read()?;
        self.check_leases(Some(path), owner)?;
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
        out.sort_by_key(|s| s.created_ms);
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
        let gate = self.lease_gate()?;
        let _guard = gate.read()?;
        self.check_leases(None, None)?;
        self.refresh_index()?;
        let manifest = self.load_snapshot(id)?;
        let mut current: BTreeMap<String, IndexEntry> = {
            let state = self.inner.state.lock();
            state.index.clone()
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
                    let mut dir = resolved.parent();
                    while let Some(d) = dir {
                        if d == self.inner.workspace {
                            break;
                        }
                        if fs::remove_dir(d).is_err() {
                            break;
                        }
                        dir = d.parent();
                    }
                }
            }
        }

        struct RestoreTask<'a> {
            path: String,
            resolved: PathBuf,
            hash: &'a str,
            size: u64,
            stamp: Option<BlobStamp>,
            cached: Option<Arc<Vec<u8>>>,
        }

        let mut to_restore: Vec<RestoreTask<'_>> = Vec::new();
        {
            let state = self.inner.state.lock();
            for (path, file) in &manifest.files {
                let unchanged = current
                    .get(path)
                    .map(|cur| cur.hash == file.hash)
                    .unwrap_or(false);
                if unchanged {
                    continue;
                }
                to_restore.push(RestoreTask {
                    path: path.clone(),
                    resolved: self.inner.workspace.join(path),
                    hash: file.hash.as_str(),
                    size: file.size,
                    stamp: state.blob_stamps.get(&file.hash).copied(),
                    cached: state.blob_cache.get(&file.hash).cloned(),
                });
            }
        }

        let mut parent_dirs = BTreeSet::new();
        for task in &to_restore {
            if let Some(parent) = task.resolved.parent() {
                if parent != self.inner.workspace {
                    parent_dirs.insert(parent.to_path_buf());
                }
            }
        }
        for dir in parent_dirs {
            fs::create_dir_all(dir)?;
        }

        if snapshot_threads_for(to_restore.len()) > 1 {
            to_restore.sort_by_key(|task| std::cmp::Reverse(task.size));
        }
        let pid = std::process::id();
        let restored_entries = run_work_pool(&to_restore, |task| {
            let mtime = self.restore_blob_and_mtime(
                task.hash,
                task.size,
                task.cached.as_ref(),
                task.stamp,
                &task.resolved,
                pid,
            )?;
            Ok((
                task.path.clone(),
                IndexEntry {
                    hash: task.hash.to_string(),
                    size: task.size,
                    mtime_ns: mtime,
                },
            ))
        })?;
        self.remove_empty_dirs()?;

        current.retain(|path, _| manifest.files.contains_key(path));
        for (path, entry) in restored_entries {
            current.insert(path, entry);
        }
        self.inner.state.lock().index = current;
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
        struct ScannedFile {
            path: PathBuf,
            rel: String,
            size: u64,
            mtime_ns: u128,
        }

        let mut scanned = Vec::new();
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
            let meta = entry.metadata()?;
            scanned.push(ScannedFile {
                path: entry.into_path(),
                rel,
                size: meta.len(),
                mtime_ns: mtime_ns(&meta),
            });
        }

        let (mut to_hash, seen_for_prune): (Vec<ScannedFile>, Option<HashSet<String>>) = {
            let mut state = self.inner.state.lock();
            if state.index.is_empty() {
                (scanned, None)
            } else {
                let mut existing_seen = 0usize;
                let mut changed_indices = Vec::new();
                for (i, item) in scanned.iter().enumerate() {
                    match state.index.get(&item.rel) {
                        Some(cached) => {
                            existing_seen += 1;
                            if cached.size != item.size || cached.mtime_ns != item.mtime_ns {
                                changed_indices.push(i);
                            }
                        }
                        None => changed_indices.push(i),
                    }
                }
                let needs_prune = existing_seen < state.index.len();
                if changed_indices.is_empty() {
                    if needs_prune {
                        let present: HashSet<&str> =
                            scanned.iter().map(|item| item.rel.as_str()).collect();
                        state
                            .index
                            .retain(|path, _| present.contains(path.as_str()));
                    }
                    return Ok(());
                }
                let seen = if needs_prune {
                    Some(scanned.iter().map(|item| item.rel.clone()).collect())
                } else {
                    None
                };
                let mut to_hash = Vec::with_capacity(changed_indices.len());
                let mut next_keep = 0usize;
                for (i, item) in scanned.into_iter().enumerate() {
                    if changed_indices.get(next_keep) == Some(&i) {
                        to_hash.push(item);
                        next_keep += 1;
                    }
                }
                (to_hash, seen)
            }
        };

        if to_hash.is_empty() {
            return Ok(());
        }

        if snapshot_threads_for(to_hash.len()) > 1 {
            to_hash.sort_by_key(|f| std::cmp::Reverse(f.size));
        }

        let hashed = run_work_pool(&to_hash, |item| {
            let data = read_file_sized(&item.path, item.size)?;
            let hash = sha256_hex(&data);
            let actual_size = data.len() as u64;
            Ok((item.rel.clone(), hash, actual_size, item.mtime_ns, data))
        })?;

        let mut state = self.inner.state.lock();
        if let Some(seen) = seen_for_prune {
            state.index.retain(|path, _| seen.contains(path));
        }
        state.blob_cache.reserve(hashed.len());
        for (rel, hash, size, mtime_ns, data) in hashed {
            state
                .blob_cache
                .entry(hash.clone())
                .or_insert_with(|| Arc::new(data));
            state.index.insert(
                rel,
                IndexEntry {
                    hash,
                    size,
                    mtime_ns,
                },
            );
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
        struct BlobPersistTask<'a> {
            hash: &'a str,
            path: &'a str,
            size: u64,
            cached: Option<Arc<Vec<u8>>>,
            replace_existing: bool,
        }

        let mut seen_hashes = HashSet::with_capacity(files.len());
        let mut tasks = Vec::with_capacity(files.len());
        {
            let state = self.inner.state.lock();
            for (path, file) in files {
                if seen_hashes.insert(file.hash.as_str()) {
                    tasks.push(BlobPersistTask {
                        hash: file.hash.as_str(),
                        path: path.as_str(),
                        size: file.size,
                        cached: state.blob_cache.get(&file.hash).cloned(),
                        replace_existing: false,
                    });
                }
            }
        }

        // Single directory scan avoids N per-blob stat calls on cold snapshots (blobs/ is empty)
        // and detects truncated blobs left by a prior crash on warm snapshots. Falls back to
        // per-blob checks if the store holds far more historical blobs.
        let scanned_existing = if tasks.len() >= PARALLEL_MIN_ITEMS {
            let cap = tasks.len().saturating_mul(8).max(4096);
            let mut existing: HashMap<String, Option<u64>> = HashMap::new();
            let mut complete = true;
            if let Ok(rd) = fs::read_dir(&self.inner.blobs) {
                for entry in rd.flatten() {
                    if existing.len() >= cap {
                        complete = false;
                        break;
                    }
                    if let Some(name) = entry.file_name().to_str() {
                        if !name.ends_with(".osminiai-tmp") {
                            let len = entry.metadata().ok().map(|m| m.len());
                            existing.insert(name.to_string(), len);
                        }
                    }
                }
            } else {
                complete = false;
            }
            if complete {
                tasks.retain_mut(|t| match existing.get(t.hash) {
                    Some(Some(len)) if *len == t.size => false,
                    Some(_) => {
                        t.replace_existing = true;
                        true
                    }
                    None => true,
                });
                true
            } else {
                false
            }
        } else {
            false
        };

        if tasks.is_empty() {
            return Ok(());
        }

        if snapshot_threads_for(tasks.len()) > 1 {
            tasks.sort_by_key(|t| std::cmp::Reverse(t.size));
        }

        let pid = std::process::id();
        let newly_cached = run_work_pool(&tasks, |task| {
            let mut replace = task.replace_existing;
            if !scanned_existing {
                if let Ok(meta) = fs::metadata(self.inner.blobs.join(task.hash)) {
                    if meta.len() == task.size {
                        return Ok(None);
                    }
                    replace = true;
                }
            }
            let data = if let Some(cached) = &task.cached {
                Arc::clone(cached)
            } else {
                let bytes = read_file_sized(&self.inner.workspace.join(task.path), task.size)?;
                if sha256_hex(&bytes) != task.hash {
                    return Err(OsMiniError::Invalid(format!(
                        "workspace file {} changed while snapshotting",
                        task.path
                    )));
                }
                Arc::new(bytes)
            };
            let stamp = write_blob_direct(&self.inner.blobs, task.hash, &data, pid, replace)?;
            Ok(Some((task.hash, data, stamp)))
        })?;

        let mut state = self.inner.state.lock();
        for (hash, data, stamp) in newly_cached.into_iter().flatten() {
            if let Some(stamp) = stamp {
                state.blob_stamps.insert(hash.to_owned(), stamp);
            }
            state.blob_cache.entry(hash.to_owned()).or_insert(data);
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
        if sha256_hex(&data) != hash {
            return Err(OsMiniError::Invalid(format!(
                "blob {hash} failed integrity check"
            )));
        }
        self.inner
            .state
            .lock()
            .blob_cache
            .insert(hash.to_string(), Arc::new(data.clone()));
        Ok(data)
    }

    fn restore_blob_and_mtime(
        &self,
        hash: &str,
        expected_size: u64,
        cached: Option<&Arc<Vec<u8>>>,
        stamp: Option<BlobStamp>,
        dest: &Path,
        pid: u32,
    ) -> Result<u128> {
        let blob_path = self.inner.blobs.join(hash);
        let current = fs::metadata(&blob_path)
            .ok()
            .and_then(BlobStamp::from_metadata);
        let bytes: Cow<'_, [u8]> = if let Some(data) = cached.filter(|data| {
            stamp.is_some() && stamp == current && data.len() as u64 == expected_size
        }) {
            Cow::Borrowed(data)
        } else {
            let disk = match read_file_sized(&blob_path, expected_size) {
                Ok(bytes) => Some(bytes),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
                Err(err) => return Err(err.into()),
            };
            let missing = disk.is_none();
            if let Some(bytes) = disk.filter(|bytes| sha256_hex(bytes) == hash) {
                if let Some(stamp) = current {
                    self.inner
                        .state
                        .lock()
                        .blob_stamps
                        .insert(hash.to_owned(), stamp);
                }
                Cow::Owned(bytes)
            } else if let Some(good) = cached.filter(|data| sha256_hex(data) == hash) {
                write_blob_atomic(&self.inner.blobs, hash, good, pid, false)?;
                Cow::Borrowed(good)
            } else if missing {
                return Err(OsMiniError::NotFound(format!("blob {hash}")));
            } else {
                return Err(OsMiniError::Invalid(format!(
                    "blob {hash} failed integrity check"
                )));
            }
        };

        // Avoid following symlinks or truncating another hard link's contents.
        #[cfg(unix)]
        {
            use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
            if let Ok(mut file) = fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(false)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                .open(dest)
            {
                let meta = file.metadata()?;
                if meta.is_file() && meta.nlink() == 1 {
                    if meta.len() > bytes.len() as u64 {
                        file.set_len(bytes.len() as u64)?;
                    }
                    file.write_all(&bytes)?;
                    return Ok(mtime_ns(&file.metadata()?));
                }
            }
        }
        let parent = dest.parent().unwrap_or(&self.inner.workspace);
        let tmp = temp_path_in(parent, pid);
        #[cfg(not(unix))]
        if let Ok(mut file) = fs::File::create_new(dest) {
            file.write_all(&bytes)?;
            return Ok(mtime_ns(&file.metadata()?));
        }
        // Replace links and files we cannot safely overwrite in place.
        if let Err(err) = fs::write(&tmp, &bytes) {
            let _ = fs::remove_file(&tmp);
            return Err(err.into());
        }
        if let Err(err) = fs::rename(&tmp, dest) {
            let _ = fs::remove_file(&tmp);
            return Err(err.into());
        }
        let meta = fs::metadata(dest)?;
        Ok(mtime_ns(&meta))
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
        // A missing parent can itself be nested below an escaping link.
        for ancestor in joined.ancestors() {
            match fs::symlink_metadata(ancestor) {
                Ok(_) => {
                    self.ensure_inside(ancestor)?;
                    break;
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e.into()),
            }
        }
        Ok(joined)
    }

    fn join_sanitized(&self, path: &str) -> Result<PathBuf> {
        let rel = sanitize_rel(path)?;
        Ok(self.inner.workspace.join(rel))
    }

    fn ensure_inside(&self, path: &Path) -> Result<()> {
        let root = fs::canonicalize(&self.inner.workspace)?;
        let canon = fs::canonicalize(path)?;
        if !canon.starts_with(&root) {
            return Err(OsMiniError::PathEscape(path.display().to_string()));
        }
        Ok(())
    }

    fn rel_string(&self, path: &Path) -> Result<String> {
        let rel = path
            .strip_prefix(&self.inner.workspace)
            .map_err(|_| OsMiniError::PathEscape(path.display().to_string()))?;
        let text = rel.to_string_lossy();
        if text.contains('\\') {
            Ok(text.replace('\\', "/"))
        } else {
            Ok(text.into_owned())
        }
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

fn configured_snapshot_threads() -> usize {
    if let Ok(raw) = std::env::var("OSMINIAI_SNAPSHOT_THREADS") {
        if let Ok(parsed) = raw.trim().parse::<usize>() {
            return parsed.clamp(1, 64);
        }
    }
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
        .clamp(1, MAX_SNAPSHOT_THREADS)
}

fn snapshot_threads_for(item_count: usize) -> usize {
    if item_count < PARALLEL_MIN_ITEMS {
        return 1;
    }
    configured_snapshot_threads().min(item_count)
}

fn run_work_pool<T, R, F>(items: &[T], worker_fn: F) -> Result<Vec<R>>
where
    T: Sync,
    R: Send,
    F: Fn(&T) -> Result<R> + Sync,
{
    let threads = snapshot_threads_for(items.len());
    if threads <= 1 {
        let mut out = Vec::with_capacity(items.len());
        for item in items {
            out.push(worker_fn(item)?);
        }
        return Ok(out);
    }

    let next = AtomicUsize::new(0);
    let failed = AtomicBool::new(false);
    let first_err: Mutex<Option<OsMiniError>> = Mutex::new(None);
    let buckets: Mutex<Vec<Vec<R>>> = Mutex::new(Vec::with_capacity(threads));

    let run_worker = || {
        let mut local = Vec::new();
        while !failed.load(Ordering::Relaxed) {
            let idx = next.fetch_add(1, Ordering::Relaxed);
            let Some(item) = items.get(idx) else {
                break;
            };
            match worker_fn(item) {
                Ok(res) => local.push(res),
                Err(err) => {
                    failed.store(true, Ordering::Relaxed);
                    let mut slot = first_err.lock();
                    if slot.is_none() {
                        *slot = Some(err);
                    }
                    break;
                }
            }
        }
        if !local.is_empty() && !failed.load(Ordering::Relaxed) {
            buckets.lock().push(local);
        }
    };

    std::thread::scope(|scope| {
        for _ in 1..threads {
            scope.spawn(&run_worker);
        }
        run_worker();
    });

    if let Some(err) = first_err.into_inner() {
        return Err(err);
    }
    let mut out = Vec::with_capacity(items.len());
    for mut chunk in buckets.into_inner() {
        out.append(&mut chunk);
    }
    Ok(out)
}

fn temp_path_in(dir: &Path, pid: u32) -> PathBuf {
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    dir.join(format!(".tmp-{pid}-{seq}.osminiai-tmp"))
}

fn read_file_sized(path: &Path, expected_size: u64) -> std::io::Result<Vec<u8>> {
    let mut file = fs::File::open(path)?;
    let cap = usize::try_from(expected_size.min(MAX_INITIAL_READ_CAP)).unwrap_or(0);
    // Avoid File::read_to_end's internal metadata() + stream_position() syscalls.
    let mut buf = vec![0u8; cap.saturating_add(1)];
    let mut pos = 0usize;
    loop {
        if pos == buf.len() {
            let grow = buf.len().clamp(4096, 1024 * 1024);
            buf.resize(buf.len().saturating_add(grow), 0);
        }
        match file.read(&mut buf[pos..]) {
            Ok(0) => {
                buf.truncate(pos);
                return Ok(buf);
            }
            Ok(n) => {
                pos += n;
            }
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
    }
}

fn write_blob_direct(
    blobs_dir: &Path,
    hash: &str,
    data: &[u8],
    pid: u32,
    replace_existing: bool,
) -> Result<Option<BlobStamp>> {
    if replace_existing {
        return write_blob_atomic(blobs_dir, hash, data, pid, false).map(|_| None);
    }
    let dest = blobs_dir.join(hash);
    match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&dest)
    {
        Ok(mut file) => {
            if let Err(err) = file.write_all(data) {
                drop(file);
                let _ = fs::remove_file(&dest);
                return Err(err.into());
            }
            Ok(file.metadata().ok().and_then(BlobStamp::from_metadata))
        }
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
            // If an earlier crash left a truncated blob of the wrong length, heal it atomically.
            if let Ok(meta) = fs::metadata(&dest) {
                if meta.len() != data.len() as u64 {
                    return write_blob_atomic(blobs_dir, hash, data, pid, false).map(|_| None);
                }
            }
            Ok(None)
        }
        Err(err) => Err(err.into()),
    }
}

fn write_blob_atomic(
    blobs_dir: &Path,
    hash: &str,
    data: &[u8],
    pid: u32,
    check_exists: bool,
) -> Result<()> {
    let dest = blobs_dir.join(hash);
    if check_exists && dest.exists() {
        return Ok(());
    }
    let tmp = temp_path_in(blobs_dir, pid);
    if let Err(err) = fs::write(&tmp, data) {
        let _ = fs::remove_file(&tmp);
        return Err(err.into());
    }
    match fs::rename(&tmp, &dest) {
        Ok(()) => Ok(()),
        Err(err) => {
            let _ = fs::remove_file(&tmp);
            if dest.exists() {
                Ok(())
            } else {
                Err(err.into())
            }
        }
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

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    struct EnvVarGuard {
        key: &'static str,
        prev: Option<String>,
    }

    impl EnvVarGuard {
        fn set(key: &'static str, val: &str) -> Self {
            let prev = std::env::var(key).ok();
            std::env::set_var(key, val);
            Self { key, prev }
        }
    }

    impl Drop for EnvVarGuard {
        fn drop(&mut self) {
            match &self.prev {
                Some(v) => std::env::set_var(self.key, v),
                None => std::env::remove_var(self.key),
            }
        }
    }

    fn collect_workspace_bytes(root: &Path) -> BTreeMap<String, Vec<u8>> {
        let mut out = BTreeMap::new();
        for entry in WalkDir::new(root).into_iter().filter_map(|e| e.ok()) {
            if entry.file_type().is_file() {
                let rel = entry
                    .path()
                    .strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                out.insert(rel, fs::read(entry.path()).unwrap());
            }
        }
        out
    }

    fn count_temp_files(root: &Path) -> usize {
        WalkDir::new(root)
            .into_iter()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_type().is_file() && is_temp_name(e.file_name()))
            .count()
    }

    fn populate_nested_tree(workspace: &Path, count: usize) -> BTreeMap<String, Vec<u8>> {
        let dirs = [
            "src/core",
            "src/net/http",
            "js/components",
            "assets/textures/ui",
            "tests/fixtures/nested",
        ];
        let mut expected = BTreeMap::new();
        for i in 0..count {
            let dir = dirs[i % dirs.len()];
            let rel = format!("{dir}/file_{i:04}.dat");
            let full = workspace.join(&rel);
            fs::create_dir_all(full.parent().unwrap()).unwrap();
            // Include repeated payloads every 17th file to exercise blob deduplication.
            let payload: Vec<u8> = if i % 17 == 0 {
                b"shared-dedup-payload-across-nested-files".repeat(16)
            } else {
                let len = 512 + ((i * 137) % 4096);
                (0..len)
                    .map(|b| ((i.wrapping_mul(31).wrapping_add(b)) & 0xff) as u8)
                    .collect()
            };
            fs::write(&full, &payload).unwrap();
            expected.insert(rel, payload);
        }
        expected
    }

    #[test]
    fn parallel_snapshot_and_rollback_nested_tree_byte_for_byte() {
        let _guard = ENV_LOCK.lock();
        let _env = EnvVarGuard::set("OSMINIAI_SNAPSHOT_THREADS", "8");

        let dir = tempdir().unwrap();
        let workspace = dir.path().join("workspace");
        fs::create_dir_all(&workspace).unwrap();
        let original = populate_nested_tree(&workspace, 320);

        // Open in a fresh Vfs (exercises parallel refresh_index on cold workspace).
        let vfs = Vfs::open(dir.path()).unwrap();
        let meta = vfs.snapshot_create(Some("parallel-base")).unwrap();
        assert_eq!(meta.file_count, 320);
        assert_eq!(count_temp_files(dir.path()), 0);

        // Mutate workspace: modify ~40%, delete ~20%, add brand new nested files.
        for (idx, (rel, _)) in original.iter().enumerate() {
            let full = workspace.join(rel);
            if idx % 5 == 0 {
                fs::remove_file(&full).unwrap();
            } else if idx % 2 == 0 {
                fs::write(&full, format!("mutated-content-{idx}")).unwrap();
            }
        }
        for extra in 0..40 {
            let extra_path = workspace.join(format!("extra/sub_{}/added_{extra}.txt", extra % 4));
            fs::create_dir_all(extra_path.parent().unwrap()).unwrap();
            fs::write(&extra_path, format!("extra-{extra}")).unwrap();
        }

        // Reopen in a fresh Vfs to simulate a new CLI process doing rollback.
        let vfs2 = Vfs::open(dir.path()).unwrap();
        let restored = vfs2.snapshot_rollback("parallel-base").unwrap();
        assert_eq!(restored.id, meta.id);
        assert_eq!(count_temp_files(dir.path()), 0);
        assert!(!workspace.join("extra").exists());

        let after = collect_workspace_bytes(&workspace);
        assert_eq!(after, original);
    }

    #[test]
    fn threads_1_and_threads_8_produce_identical_snapshots_and_rollbacks() {
        let _guard = ENV_LOCK.lock();

        let dir1 = tempdir().unwrap();
        let dir8 = tempdir().unwrap();
        let ws1 = dir1.path().join("workspace");
        let ws8 = dir8.path().join("workspace");
        fs::create_dir_all(&ws1).unwrap();
        fs::create_dir_all(&ws8).unwrap();
        let expected1 = populate_nested_tree(&ws1, 200);
        let expected8 = populate_nested_tree(&ws8, 200);
        assert_eq!(expected1, expected8);

        let (m1, m8) = {
            let _e1 = EnvVarGuard::set("OSMINIAI_SNAPSHOT_THREADS", "1");
            let v1 = Vfs::open(dir1.path()).unwrap();
            let meta1 = v1.snapshot_create(Some("cmp")).unwrap();
            let man1 = v1.load_snapshot(&meta1.id).unwrap();
            drop(_e1);

            let _e8 = EnvVarGuard::set("OSMINIAI_SNAPSHOT_THREADS", "8");
            let v8 = Vfs::open(dir8.path()).unwrap();
            let meta8 = v8.snapshot_create(Some("cmp")).unwrap();
            let man8 = v8.load_snapshot(&meta8.id).unwrap();
            (man1, man8)
        };

        assert_eq!(m1.meta.file_count, m8.meta.file_count);
        assert_eq!(m1.meta.total_bytes, m8.meta.total_bytes);
        assert_eq!(m1.files, m8.files);

        // Compare blob directories byte-for-byte.
        let blobs1 = collect_workspace_bytes(&dir1.path().join("blobs"));
        let blobs8 = collect_workspace_bytes(&dir8.path().join("blobs"));
        assert_eq!(blobs1, blobs8);

        // Rewrite all files in both workspaces, then roll back with threads=1 vs threads=8.
        for rel in expected1.keys() {
            fs::write(ws1.join(rel), b"overwritten").unwrap();
            fs::write(ws8.join(rel), b"overwritten").unwrap();
        }
        {
            let _e1 = EnvVarGuard::set("OSMINIAI_SNAPSHOT_THREADS", "1");
            Vfs::open(dir1.path())
                .unwrap()
                .snapshot_rollback("cmp")
                .unwrap();
        }
        {
            let _e8 = EnvVarGuard::set("OSMINIAI_SNAPSHOT_THREADS", "8");
            Vfs::open(dir8.path())
                .unwrap()
                .snapshot_rollback("cmp")
                .unwrap();
        }
        assert_eq!(collect_workspace_bytes(&ws1), expected1);
        assert_eq!(collect_workspace_bytes(&ws8), expected8);
    }

    #[test]
    fn manifest_format_is_cross_compatible_with_v1_8_0() {
        let dir = tempdir().unwrap();
        let workspace = dir.path().join("workspace");
        let blobs = dir.path().join("blobs");
        let snapshots = dir.path().join("snapshots");
        fs::create_dir_all(&workspace).unwrap();
        fs::create_dir_all(&blobs).unwrap();
        fs::create_dir_all(&snapshots).unwrap();

        // Construct a legacy v1.8.0 manifest + blobs manually on disk.
        let mut files_json = serde_json::Map::new();
        let mut expected = BTreeMap::new();
        let mut total_bytes = 0u64;
        for i in 0..48 {
            let rel = format!("pkg/sub_{}/item_{i}.txt", i % 4);
            let data = format!("legacy-content-{i}-{}", "x".repeat(i * 11)).into_bytes();
            let hash = sha256_hex(&data);
            fs::write(blobs.join(&hash), &data).unwrap();
            total_bytes += data.len() as u64;
            files_json.insert(
                rel.clone(),
                serde_json::json!({ "hash": hash, "size": data.len() }),
            );
            expected.insert(rel, data);
        }
        let legacy_id = "snap-1700000000000-deadbeef";
        let legacy_manifest = serde_json::json!({
            "meta": {
                "id": legacy_id,
                "name": "legacy-snap",
                "created_ms": 1700000000000u64,
                "file_count": expected.len(),
                "total_bytes": total_bytes,
            },
            "files": files_json,
        });
        fs::write(
            snapshots.join(format!("{legacy_id}.json")),
            serde_json::to_vec(&legacy_manifest).unwrap(),
        )
        .unwrap();
        fs::write(snapshots.join("name-legacy-snap.txt"), legacy_id).unwrap();

        // Roll back from empty workspace using the new parallel implementation.
        let vfs = Vfs::open(dir.path()).unwrap();
        let meta = vfs.snapshot_rollback("legacy-snap").unwrap();
        assert_eq!(meta.id, legacy_id);
        assert_eq!(collect_workspace_bytes(&workspace), expected);

        // Now create a new snapshot and verify its JSON adheres to the exact legacy schema.
        let new_meta = vfs.snapshot_create(Some("new-snap")).unwrap();
        let raw: serde_json::Value = serde_json::from_slice(
            &fs::read(snapshots.join(format!("{}.json", new_meta.id))).unwrap(),
        )
        .unwrap();
        assert_eq!(raw["meta"]["id"], new_meta.id);
        assert_eq!(raw["meta"]["name"], "new-snap");
        assert_eq!(raw["meta"]["file_count"], expected.len());
        assert_eq!(raw["meta"]["total_bytes"], total_bytes);
        let raw_files = raw["files"].as_object().unwrap();
        assert_eq!(raw_files.len(), expected.len());
        for (rel, data) in &expected {
            assert_eq!(raw_files[rel]["hash"], sha256_hex(data));
            assert_eq!(raw_files[rel]["size"], data.len());
        }
    }

    #[test]
    fn error_paths_leave_no_temp_files() {
        let _guard = ENV_LOCK.lock();
        let _env = EnvVarGuard::set("OSMINIAI_SNAPSHOT_THREADS", "4");

        // 1. Missing blob during rollback: must fail, leave no .osminiai-tmp, and preserve dest.
        let dir = tempdir().unwrap();
        let workspace = dir.path().join("workspace");
        fs::create_dir_all(&workspace).unwrap();
        let expected = populate_nested_tree(&workspace, 64);
        let vfs = Vfs::open(dir.path()).unwrap();
        let meta = vfs.snapshot_create(Some("s1")).unwrap();
        let manifest = vfs.load_snapshot(&meta.id).unwrap();
        let victim_rel = expected.keys().next().unwrap().clone();
        let victim_hash = manifest.files[&victim_rel].hash.clone();
        fs::remove_file(dir.path().join("blobs").join(&victim_hash)).unwrap();
        fs::write(workspace.join(&victim_rel), b"keep-me-intact-on-error").unwrap();

        let reopened = Vfs::open(dir.path()).unwrap();
        let err = reopened.snapshot_rollback("s1").unwrap_err();
        assert!(matches!(err, OsMiniError::NotFound(_)));
        assert_eq!(count_temp_files(dir.path()), 0);
        assert_eq!(
            fs::read(workspace.join(&victim_rel)).unwrap(),
            b"keep-me-intact-on-error"
        );

        // 2. File changed while snapshotting (cache miss path in persist_manifest_blobs).
        let dir2 = tempdir().unwrap();
        let ws2 = dir2.path().join("workspace");
        fs::create_dir_all(&ws2).unwrap();
        let files2 = populate_nested_tree(&ws2, 64);
        let vfs2 = Vfs::open(dir2.path()).unwrap();
        let manifest_files: BTreeMap<String, SnapshotFile> = files2
            .iter()
            .map(|(rel, data)| {
                (
                    rel.clone(),
                    SnapshotFile {
                        hash: sha256_hex(data),
                        size: data.len() as u64,
                    },
                )
            })
            .collect();
        // Clear blob_cache and mutate one file so persist_manifest_blobs detects the mismatch.
        vfs2.inner.state.lock().blob_cache.clear();
        let changed_rel = files2.keys().nth(10).unwrap();
        fs::write(ws2.join(changed_rel), b"mutated-mid-snapshot").unwrap();
        let err = vfs2.persist_manifest_blobs(&manifest_files).unwrap_err();
        assert!(matches!(err, OsMiniError::Invalid(_)));
        assert_eq!(count_temp_files(dir2.path()), 0);
    }

    #[cfg(unix)]
    #[test]
    fn parallel_refresh_index_fails_on_unreadable_file() {
        use std::os::unix::fs::PermissionsExt;
        // Root ignores mode 000 permissions.
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        let _guard = ENV_LOCK.lock();
        let _env = EnvVarGuard::set("OSMINIAI_SNAPSHOT_THREADS", "4");

        let dir = tempdir().unwrap();
        let workspace = dir.path().join("workspace");
        fs::create_dir_all(&workspace).unwrap();
        populate_nested_tree(&workspace, 64);

        let blocked = workspace.join("src/core/file_0000.dat");
        fs::set_permissions(&blocked, fs::Permissions::from_mode(0o000)).unwrap();
        // Matching v1.8.0: Vfs::open eagerly indexes the workspace and fails on unreadable files.
        let open_res = Vfs::open(dir.path());
        fs::set_permissions(&blocked, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(open_res.is_err());

        // Also verify a file becoming unreadable after Vfs::open fails snapshot_create cleanly.
        let vfs = Vfs::open(dir.path()).unwrap();
        let newly_blocked = workspace.join("src/core/newly_added.dat");
        fs::write(&newly_blocked, b"secret").unwrap();
        fs::set_permissions(&newly_blocked, fs::Permissions::from_mode(0o000)).unwrap();
        let snap_res = vfs.snapshot_create(Some("should-fail"));
        fs::set_permissions(&newly_blocked, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(snap_res.is_err());
        assert_eq!(count_temp_files(dir.path()), 0);
    }

    #[test]
    fn vfs_open_populates_index_for_non_snapshot_callers() {
        let dir = tempdir().unwrap();
        let workspace = dir.path().join("workspace");
        fs::create_dir_all(workspace.join("notes")).unwrap();
        fs::write(workspace.join("notes/pre.txt"), b"pre-existing").unwrap();

        let vfs = Vfs::open(dir.path()).unwrap();
        assert!(vfs.inner.state.lock().index.contains_key("notes/pre.txt"));
        let st = vfs.stat("notes/pre.txt").unwrap();
        assert_eq!(st.hash.as_deref(), Some(sha256_hex(b"pre-existing").as_str()));
        assert_eq!(vfs.list("notes").unwrap().len(), 1);
        assert_eq!(vfs.read_to_string("notes/pre.txt").unwrap(), "pre-existing");
    }

    #[test]
    fn rollback_rechecks_same_size_and_missing_blobs() {
        let dir = tempdir().unwrap();
        let vfs = Vfs::open(dir.path()).unwrap();
        vfs.write("file", b"base").unwrap();
        vfs.snapshot_create(Some("base")).unwrap();
        let hash = sha256_hex(b"base");
        let blob = dir.path().join("blobs").join(&hash);
        assert!(vfs.inner.state.lock().blob_stamps.contains_key(&hash));

        fs::write(&blob, b"oops").unwrap();
        fs::File::options()
            .write(true)
            .open(&blob)
            .unwrap()
            .set_modified(UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000))
            .unwrap();
        for missing in [false, true] {
            if missing {
                fs::remove_file(&blob).unwrap();
            }
            vfs.write("file", b"longer").unwrap();
            vfs.snapshot_rollback("base").unwrap();
            assert_eq!(vfs.read("file").unwrap(), b"base");
            assert_eq!(fs::read(&blob).unwrap(), b"base");
        }
    }

    #[test]
    fn corrupt_or_truncated_blob_is_detected_and_healed() {
        let _guard = ENV_LOCK.lock();
        let _env = EnvVarGuard::set("OSMINIAI_SNAPSHOT_THREADS", "4");

        let dir = tempdir().unwrap();
        let workspace = dir.path().join("workspace");
        fs::create_dir_all(&workspace).unwrap();
        let expected = populate_nested_tree(&workspace, 64);

        let vfs = Vfs::open(dir.path()).unwrap();
        let meta = vfs.snapshot_create(Some("base")).unwrap();
        let manifest = vfs.load_snapshot(&meta.id).unwrap();
        let victim_rel = expected.keys().next().unwrap().clone();
        let victim_hash = manifest.files[&victim_rel].hash.clone();
        let victim_blob = dir.path().join("blobs").join(&victim_hash);

        // 1. Truncated blob on disk is healed by a subsequent snapshot_create.
        fs::write(&victim_blob, b"short").unwrap();
        vfs.snapshot_create(Some("heal")).unwrap();
        assert_eq!(fs::read(&victim_blob).unwrap(), expected[&victim_rel]);

        // 2. Corrupt blob during rollback when cached in-process heals the blob and restores file.
        fs::write(&victim_blob, b"corrupted-bytes-on-disk").unwrap();
        fs::write(workspace.join(&victim_rel), b"modified").unwrap();
        vfs.snapshot_rollback("base").unwrap();
        assert_eq!(fs::read(workspace.join(&victim_rel)).unwrap(), expected[&victim_rel]);
        assert_eq!(fs::read(&victim_blob).unwrap(), expected[&victim_rel]);

        // 3. Corrupt blob on fresh Vfs (no cache) fails rollback without touching workspace file.
        fs::write(&victim_blob, b"corrupted-no-cache").unwrap();
        fs::write(workspace.join(&victim_rel), b"keep-safe").unwrap();
        let reopened = Vfs::open(dir.path()).unwrap();
        let err = reopened.snapshot_rollback("base").unwrap_err();
        assert!(matches!(err, OsMiniError::Invalid(_)));
        assert_eq!(fs::read(workspace.join(&victim_rel)).unwrap(), b"keep-safe");
        assert_eq!(count_temp_files(dir.path()), 0);
    }
}
