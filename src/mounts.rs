use crate::error::{OsMiniError, Result};
use crate::vfs::{sanitize_rel, FileStat};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;
use walkdir::WalkDir;

const MOUNT_PREFIX: &str = "mounts";
const MAX_MOUNT_READ_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RoMount {
    pub alias: String,
    pub host_path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct MountFile {
    #[serde(default)]
    pub mounts: Vec<RoMount>,
}

#[derive(Debug, Clone, Default)]
pub struct MountTable {
    mounts: Vec<ResolvedMount>,
}

#[derive(Debug, Clone)]
struct ResolvedMount {
    alias: String,
    host_path: PathBuf,
    canonical: PathBuf,
}

impl MountTable {
    pub fn new() -> Self {
        Self { mounts: Vec::new() }
    }

    pub fn list(&self) -> Vec<RoMount> {
        self.mounts
            .iter()
            .map(|m| RoMount {
                alias: m.alias.clone(),
                host_path: m.host_path.display().to_string(),
            })
            .collect()
    }

    pub fn is_empty(&self) -> bool {
        self.mounts.is_empty()
    }

    /// Canonical host folders of the registered mounts.
    pub fn host_roots(&self) -> Vec<PathBuf> {
        self.mounts.iter().map(|m| m.canonical.clone()).collect()
    }

    pub fn add(&mut self, host_path: impl AsRef<Path>, alias: &str) -> Result<RoMount> {
        let mount = validate_mount(host_path.as_ref(), alias)?;
        if self.mounts.iter().any(|m| m.alias == mount.alias) {
            return Err(OsMiniError::Conflict(format!(
                "mount alias '{}' is already registered",
                mount.alias
            )));
        }
        let canonical = fs::canonicalize(&mount.host_path)?;
        self.mounts.push(ResolvedMount {
            alias: mount.alias.clone(),
            host_path: PathBuf::from(&mount.host_path),
            canonical,
        });
        Ok(mount)
    }

    pub fn remove(&mut self, alias: &str) -> Result<RoMount> {
        let alias = normalize_alias(alias)?;
        let idx = self
            .mounts
            .iter()
            .position(|m| m.alias == alias)
            .ok_or_else(|| OsMiniError::NotFound(format!("mount {alias}")))?;
        let removed = self.mounts.remove(idx);
        Ok(RoMount {
            alias: removed.alias,
            host_path: removed.host_path.display().to_string(),
        })
    }

    pub fn load(home: &Path, extra: &[RoMount]) -> Result<Self> {
        let mut table = Self::new();
        let path = mounts_path(home);
        if path.exists() {
            let file: MountFile = serde_json::from_slice(&fs::read(&path)?)?;
            for mount in file.mounts {
                let _ = table.add(&mount.host_path, &mount.alias);
            }
        }
        for mount in extra {
            if table.mounts.iter().any(|m| m.alias == mount.alias) {
                continue;
            }
            let _ = table.add(&mount.host_path, &mount.alias);
        }
        Ok(table)
    }

    pub fn persist(&self, home: &Path) -> Result<()> {
        fs::create_dir_all(home)?;
        let file = MountFile {
            mounts: self.list(),
        };
        fs::write(mounts_path(home), serde_json::to_vec_pretty(&file)?)?;
        Ok(())
    }

    pub fn is_mount_path(path: &str) -> bool {
        let trimmed = path.trim().trim_start_matches("./");
        trimmed == MOUNT_PREFIX
            || trimmed == "mounts/"
            || trimmed.starts_with("mounts/")
            || trimmed.starts_with("mounts\\")
    }

    pub fn resolve_existing(&self, path: &str) -> Result<PathBuf> {
        let (mount, rel) = self.split_mount_path(path)?;
        let joined = if rel.as_os_str().is_empty() {
            mount.canonical.clone()
        } else {
            mount.canonical.join(&rel)
        };
        if !joined.exists() {
            return Err(OsMiniError::NotFound(path.to_string()));
        }
        ensure_inside_mount(&mount.canonical, &joined)?;
        Ok(joined)
    }

    pub fn host_path_for(&self, path: &str) -> Result<Option<PathBuf>> {
        if !Self::is_mount_path(path) {
            return Ok(None);
        }
        Ok(Some(self.resolve_existing(path)?))
    }

    pub fn read(&self, path: &str) -> Result<Vec<u8>> {
        let resolved = self.resolve_existing(path)?;
        let meta = fs::metadata(&resolved)?;
        if meta.is_dir() {
            return Err(OsMiniError::Invalid(format!("{path} is a directory")));
        }
        if meta.len() > MAX_MOUNT_READ_BYTES {
            return Err(OsMiniError::Limit(format!(
                "file exceeds {MAX_MOUNT_READ_BYTES} byte read cap; adapters can still use the mounted host path"
            )));
        }
        Ok(fs::read(resolved)?)
    }

    pub fn list_dir(&self, path: &str) -> Result<Vec<FileStat>> {
        let trimmed = path.trim().trim_start_matches("./");
        if trimmed == MOUNT_PREFIX || trimmed == "mounts/" || trimmed.is_empty() {
            let mut entries = Vec::new();
            for mount in &self.mounts {
                entries.push(FileStat {
                    path: format!("{MOUNT_PREFIX}/{}", mount.alias),
                    is_dir: true,
                    is_file: false,
                    size: 0,
                    modified_ms: 0,
                    hash: None,
                });
            }
            entries.sort_by(|a, b| a.path.cmp(&b.path));
            return Ok(entries);
        }
        let resolved = self.resolve_existing(path)?;
        if !resolved.is_dir() {
            return Err(OsMiniError::Invalid(format!("{path} is not a directory")));
        }
        let mut entries = Vec::new();
        for entry in fs::read_dir(&resolved)? {
            let entry = entry?;
            let child = format!(
                "{}/{}",
                path.trim_end_matches('/').replace('\\', "/"),
                entry.file_name().to_string_lossy()
            );
            let host = self.resolve_existing(&child)?;
            entries.push(stat_host(&host, &child)?);
        }
        entries.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(entries)
    }

    pub fn stat(&self, path: &str) -> Result<FileStat> {
        let trimmed = path.trim().trim_start_matches("./");
        if trimmed == MOUNT_PREFIX || trimmed == "mounts/" {
            return Ok(FileStat {
                path: MOUNT_PREFIX.into(),
                is_dir: true,
                is_file: false,
                size: 0,
                modified_ms: 0,
                hash: None,
            });
        }
        let resolved = self.resolve_existing(path)?;
        stat_host(&resolved, &path.replace('\\', "/"))
    }

    pub fn glob(&self, pattern: &str) -> Result<Vec<String>> {
        let matcher = globset::Glob::new(pattern)?.compile_matcher();
        let mut hits = Vec::new();
        for mount in &self.mounts {
            let prefix = format!("{MOUNT_PREFIX}/{}", mount.alias);
            if matcher.is_match(&prefix) {
                hits.push(prefix.clone());
            }
            for entry in WalkDir::new(&mount.canonical)
                .into_iter()
                .filter_map(|e| e.ok())
            {
                if entry.path() == mount.canonical {
                    continue;
                }
                if ensure_inside_mount(&mount.canonical, entry.path()).is_err() {
                    continue;
                }
                let rel = entry
                    .path()
                    .strip_prefix(&mount.canonical)
                    .map_err(|_| OsMiniError::PathEscape(entry.path().display().to_string()))?;
                let vfs_path = format!("{prefix}/{}", rel.to_string_lossy().replace('\\', "/"));
                if matcher.is_match(&vfs_path)
                    || matcher.is_match(entry.file_name().to_string_lossy().as_ref())
                {
                    hits.push(vfs_path);
                }
            }
        }
        hits.sort();
        hits.dedup();
        Ok(hits)
    }

    fn split_mount_path(&self, path: &str) -> Result<(&ResolvedMount, PathBuf)> {
        if path.contains('\0') {
            return Err(OsMiniError::PathEscape(path.to_string()));
        }
        let normalized = path.trim().replace('\\', "/");
        let rest = normalized
            .strip_prefix("mounts/")
            .or_else(|| {
                if normalized == "mounts" {
                    Some("")
                } else {
                    None
                }
            })
            .ok_or_else(|| OsMiniError::Invalid(format!("not a mount path: {path}")))?;
        if rest.is_empty() {
            return Err(OsMiniError::Invalid(
                "mount path must include an alias, e.g. mounts/assets/hero.blend".into(),
            ));
        }
        let mut parts = rest.splitn(2, '/');
        let alias = parts.next().unwrap_or("");
        let rel = parts.next().unwrap_or("");
        let alias = normalize_alias(alias)?;
        let mount = self
            .mounts
            .iter()
            .find(|m| m.alias == alias)
            .ok_or_else(|| OsMiniError::NotFound(format!("mount {alias}")))?;
        let rel = if rel.is_empty() {
            PathBuf::new()
        } else {
            sanitize_rel(rel)?
        };
        Ok((mount, rel))
    }
}

pub fn mounts_path(home: &Path) -> PathBuf {
    home.join("mounts.json")
}

pub fn parse_mount_ro(spec: &str) -> Result<(PathBuf, String)> {
    let spec = spec.trim();
    let (host, alias) = spec.rsplit_once(':').ok_or_else(|| {
        OsMiniError::Invalid("mount spec must look like <host_path>:<alias>".into())
    })?;
    if host.is_empty() || alias.is_empty() {
        return Err(OsMiniError::Invalid(
            "mount spec must look like <host_path>:<alias>".into(),
        ));
    }
    Ok((PathBuf::from(host), alias.to_string()))
}

pub fn validate_mount(host_path: &Path, alias: &str) -> Result<RoMount> {
    let alias = normalize_alias(alias)?;
    if !host_path.exists() {
        return Err(OsMiniError::NotFound(format!(
            "mount path {}",
            host_path.display()
        )));
    }
    if !host_path.is_dir() {
        return Err(OsMiniError::Invalid(format!(
            "mount path {} is not a directory",
            host_path.display()
        )));
    }
    let canonical = fs::canonicalize(host_path)?;
    if canonical.parent().is_none() {
        return Err(OsMiniError::Invalid(
            "refusing to mount a filesystem root".into(),
        ));
    }
    Ok(RoMount {
        alias,
        host_path: canonical.display().to_string(),
    })
}

pub fn reject_mount_write(path: &str) -> Result<()> {
    if MountTable::is_mount_path(path) {
        return Err(OsMiniError::Permission(format!(
            "read-only mount path cannot be written: {path}"
        )));
    }
    Ok(())
}

fn normalize_alias(alias: &str) -> Result<String> {
    let alias = alias.trim();
    if alias.is_empty()
        || alias == "."
        || alias == ".."
        || alias.contains('/')
        || alias.contains('\\')
        || alias.contains('\0')
    {
        return Err(OsMiniError::Invalid(format!("invalid mount alias '{alias}'")));
    }
    if !alias
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(OsMiniError::Invalid(format!(
            "mount alias '{alias}' may only use letters, numbers, '-' and '_'"
        )));
    }
    Ok(alias.to_string())
}

fn ensure_inside_mount(root: &Path, path: &Path) -> Result<()> {
    let canon = fs::canonicalize(path)?;
    if !canon.starts_with(root) {
        return Err(OsMiniError::PathEscape(path.display().to_string()));
    }
    Ok(())
}

fn stat_host(path: &Path, rel: &str) -> Result<FileStat> {
    let meta = fs::symlink_metadata(path)?;
    let modified_ms = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    Ok(FileStat {
        path: rel.to_string(),
        is_dir: meta.is_dir(),
        is_file: meta.is_file(),
        size: meta.len(),
        modified_ms,
        hash: None,
    })
}

pub fn link_file(src: &Path, dest: &Path) -> Result<()> {
    if dest.exists() {
        return Ok(());
    }
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(src, dest)?;
        Ok(())
    }
    #[cfg(windows)]
    {
        if std::os::windows::fs::symlink_file(src, dest).is_err() {
            fs::copy(src, dest)?;
        }
        Ok(())
    }
    #[cfg(not(any(unix, windows)))]
    {
        fs::copy(src, dest)?;
        Ok(())
    }
}

pub fn link_dir(src: &Path, dest: &Path) -> Result<()> {
    if dest.exists() {
        return Ok(());
    }
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(src, dest)?;
        Ok(())
    }
    #[cfg(windows)]
    {
        if std::os::windows::fs::symlink_dir(src, dest).is_ok() {
            return Ok(());
        }
        use std::os::windows::process::CommandExt;
        let status = std::process::Command::new("cmd")
            .creation_flags(0x0800_0000) // no console window
            .args([
                "/C",
                "mklink",
                "/J",
                &dest.display().to_string(),
                &src.display().to_string(),
            ])
            .status();
        if matches!(status, Ok(s) if s.success()) {
            return Ok(());
        }
        return Err(OsMiniError::Other(format!(
            "could not create a read-only link from {} to {}",
            src.display(),
            dest.display()
        )));
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (src, dest);
        Err(OsMiniError::Other(
            "directory mounts are not supported on this platform".into(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn validates_and_resolves_mounts() {
        let dir = tempdir().unwrap();
        let assets = dir.path().join("assets");
        fs::create_dir_all(assets.join("tex")).unwrap();
        fs::write(assets.join("tex/wood.png"), b"png").unwrap();
        let mut table = MountTable::new();
        table.add(&assets, "assets").unwrap();
        let resolved = table
            .resolve_existing("mounts/assets/tex/wood.png")
            .unwrap();
        assert_eq!(fs::read(resolved).unwrap(), b"png");
        assert_eq!(table.read("mounts/assets/tex/wood.png").unwrap(), b"png");
    }

    #[test]
    fn rejects_escape_and_writes() {
        let dir = tempdir().unwrap();
        let assets = dir.path().join("assets");
        fs::create_dir_all(&assets).unwrap();
        fs::write(dir.path().join("secret.txt"), b"nope").unwrap();
        let mut table = MountTable::new();
        table.add(&assets, "assets").unwrap();
        assert!(table
            .resolve_existing("mounts/assets/../secret.txt")
            .is_err());
        assert!(reject_mount_write("mounts/assets/tex.png").is_err());
        assert!(parse_mount_ro("only-one-part").is_err());
        let (host, alias) = parse_mount_ro(r"C:\AI\assets:game").unwrap();
        assert_eq!(alias, "game");
        assert_eq!(host, PathBuf::from(r"C:\AI\assets"));
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlink_escape() {
        let dir = tempdir().unwrap();
        let assets = dir.path().join("assets");
        fs::create_dir_all(&assets).unwrap();
        let outside = dir.path().join("outside.txt");
        fs::write(&outside, b"secret").unwrap();
        std::os::unix::fs::symlink(&outside, assets.join("link.txt")).unwrap();
        let mut table = MountTable::new();
        table.add(&assets, "assets").unwrap();
        let err = table
            .resolve_existing("mounts/assets/link.txt")
            .unwrap_err();
        assert!(matches!(err, OsMiniError::PathEscape(_)));
    }
}
