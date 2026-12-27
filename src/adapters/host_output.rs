//! `output_host`: write browser output to an explicit host path, sandboxed to
//! allowed folders (session VFS workspace, process current directory, and
//! registered mount folders). `output` stays a session-VFS-relative path.
use crate::error::{OsMiniError, Result};
use crate::mounts::MountTable;
use crate::vfs::Vfs;
use std::fs;
use std::path::{Component, Path, PathBuf};

/// Canonical folders `output_host` may write inside.
#[derive(Debug, Clone, Default)]
pub struct HostRoots {
    roots: Vec<PathBuf>,
    workspace: Option<PathBuf>,
}

impl HostRoots {
    pub fn new(roots: impl IntoIterator<Item = PathBuf>, workspace: Option<&Path>) -> Self {
        let mut list: Vec<PathBuf> = Vec::new();
        for root in roots {
            if let Ok(canon) = root.canonicalize() {
                if canon.is_dir() && !list.contains(&canon) {
                    list.push(canon);
                }
            }
        }
        Self {
            roots: list,
            workspace: workspace.and_then(|w| w.canonicalize().ok()),
        }
    }

    /// Allowed roots for a session: its VFS workspace, the process current
    /// working directory, and every registered mount folder.
    pub fn for_session(vfs: &Vfs, mounts: &MountTable) -> Self {
        let mut roots = vec![vfs.workspace().to_path_buf()];
        if let Ok(cwd) = std::env::current_dir() {
            roots.push(cwd);
        }
        roots.extend(mounts.host_roots());
        Self::new(roots, Some(vfs.workspace()))
    }

    pub fn roots(&self) -> &[PathBuf] {
        &self.roots
    }

    fn inside(&self, path: &Path) -> bool {
        self.roots.iter().any(|root| path.starts_with(root))
    }

    /// Resolve `raw` to a host file path inside an allowed root without creating anything.
    /// Relative paths are taken from the process current directory.
    pub fn resolve(&self, raw: &str) -> Result<PathBuf> {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.contains('\0') {
            return Err(OsMiniError::Invalid("output_host needs a file path".into()));
        }
        let given = Path::new(trimmed);
        if given
            .components()
            .any(|c| matches!(c, Component::ParentDir))
        {
            return Err(escape(trimmed));
        }
        let absolute = if given.is_absolute() {
            given.to_path_buf()
        } else {
            std::env::current_dir()?.join(given)
        };
        if absolute.file_name().is_none() || trimmed.ends_with(['/', '\\']) {
            return Err(OsMiniError::Invalid(format!(
                "output_host {trimmed:?} must name a file"
            )));
        }
        // Canonicalize the deepest existing ancestor (this resolves symlinks),
        // then re-append the components that do not exist yet.
        let mut existing = absolute.as_path();
        let mut rest: Vec<&std::ffi::OsStr> = Vec::new();
        let canon = loop {
            match existing.canonicalize() {
                Ok(canon) => break canon,
                Err(_) => {
                    let name = existing.file_name().ok_or_else(|| escape(trimmed))?;
                    rest.push(name);
                    existing = existing.parent().ok_or_else(|| escape(trimmed))?;
                }
            }
        };
        let mut resolved = canon;
        for name in rest.iter().rev() {
            resolved.push(name);
        }
        if !self.inside(&resolved) {
            return Err(escape(trimmed));
        }
        if resolved.is_dir() {
            return Err(OsMiniError::Invalid(format!(
                "output_host {trimmed:?} is a directory"
            )));
        }
        Ok(resolved)
    }

    /// Write `bytes` to `raw`. Parent folders are created only inside an allowed
    /// root. Files that land in the session workspace go through the VFS so its
    /// index stays current. Returns the host path written.
    pub fn write(&self, raw: &str, bytes: &[u8], vfs: Option<&Vfs>) -> Result<PathBuf> {
        let path = self.resolve(raw)?;
        if let (Some(vfs), Some(workspace)) = (vfs, self.workspace.as_deref()) {
            if let Ok(rel) = path.strip_prefix(workspace) {
                let rel = rel.to_string_lossy().replace('\\', "/");
                if !rel.is_empty() {
                    vfs.write(&rel, bytes)?;
                    return Ok(path);
                }
            }
        }
        let parent = path.parent().ok_or_else(|| escape(raw))?;
        fs::create_dir_all(parent)?;
        // Re-check after creating folders in case something raced a symlink in.
        let parent_canon = parent.canonicalize()?;
        if !self.inside(&parent_canon) {
            return Err(escape(raw));
        }
        let final_path = parent_canon.join(path.file_name().ok_or_else(|| escape(raw))?);
        if let Ok(meta) = fs::symlink_metadata(&final_path) {
            if meta.file_type().is_symlink() {
                let target = final_path.canonicalize().map_err(|_| escape(raw))?;
                if !self.inside(&target) {
                    return Err(escape(raw));
                }
            }
        }
        fs::write(&final_path, bytes)?;
        Ok(final_path)
    }
}

fn escape(raw: &str) -> OsMiniError {
    OsMiniError::Permission(format!(
        "output_host {raw:?} is outside the allowed folders (session workspace, current directory, registered mounts)"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_host_accepts_inside_and_rejects_escapes() {
        let allowed = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let roots = HostRoots::new([allowed.path().to_path_buf()], None);

        let inside = allowed.path().join("shots/deep/a.png");
        let written = roots
            .write(inside.to_str().unwrap(), b"png", None)
            .unwrap();
        assert_eq!(fs::read(&written).unwrap(), b"png");
        assert!(written.starts_with(allowed.path().canonicalize().unwrap()));

        let out = outside.path().join("a.png");
        assert!(roots.write(out.to_str().unwrap(), b"x", None).is_err());
        assert!(!out.exists());
        let out_dir = outside.path().join("made/a.png");
        assert!(roots.write(out_dir.to_str().unwrap(), b"x", None).is_err());
        assert!(!outside.path().join("made").exists(), "no folders outside roots");

        let dotdot = format!("{}/shots/../../x.png", allowed.path().display());
        assert!(roots.resolve(&dotdot).is_err());
        assert!(roots.resolve("").is_err());
        assert!(roots
            .resolve(allowed.path().join("shots").to_str().unwrap())
            .is_err());

        #[cfg(unix)]
        {
            let link = allowed.path().join("link");
            std::os::unix::fs::symlink(outside.path(), &link).unwrap();
            let via_link = link.join("a.png");
            assert!(roots.write(via_link.to_str().unwrap(), b"x", None).is_err());
            assert!(!outside.path().join("a.png").exists());
            let file_link = allowed.path().join("file-link.png");
            std::os::unix::fs::symlink(outside.path().join("t.png"), &file_link).unwrap();
            assert!(roots.write(file_link.to_str().unwrap(), b"x", None).is_err());
            assert!(!outside.path().join("t.png").exists());
        }
    }

    #[test]
    fn output_host_inside_workspace_goes_through_vfs() {
        let dir = tempfile::tempdir().unwrap();
        let vfs = Vfs::open(dir.path()).unwrap();
        let roots = HostRoots::for_session(&vfs, &MountTable::new());
        let target = vfs.workspace().join("out/page.html");
        let written = roots
            .write(target.to_str().unwrap(), b"<html>", Some(&vfs))
            .unwrap();
        assert!(written.ends_with("out/page.html"));
        assert_eq!(vfs.read("out/page.html").unwrap(), b"<html>");
    }
}
