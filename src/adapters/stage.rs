use crate::error::{OsMiniError, Result};
use crate::vfs::{sanitize_rel, Vfs};
use std::fs;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

pub struct StageDir {
    pub path: PathBuf,
}

impl StageDir {
    pub fn create(root: &Path) -> Result<Self> {
        let path = root.join(format!("run-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&path)?;
        Ok(Self { path })
    }

    /// Short temp directory for tools with tight path limits (Chromium sockets).
    pub fn create_short() -> Result<Self> {
        let id = uuid::Uuid::new_v4().simple().to_string();
        let path = std::env::temp_dir().join(format!("omi{}", &id[..10]));
        fs::create_dir_all(&path)?;
        Ok(Self { path })
    }

    pub fn stage_file(&self, vfs: &Vfs, vfs_path: &str) -> Result<PathBuf> {
        let rel = sanitize_rel(vfs_path)?;
        let dest = self.path.join(&rel);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        let data = vfs.read(vfs_path)?;
        fs::write(&dest, data)?;
        Ok(dest)
    }

    pub fn stage_workspace(&self, vfs: &Vfs) -> Result<()> {
        for entry in WalkDir::new(vfs.workspace())
            .into_iter()
            .filter_map(|e| e.ok())
        {
            if !entry.file_type().is_file() {
                continue;
            }
            let rel = entry
                .path()
                .strip_prefix(vfs.workspace())
                .map_err(|_| OsMiniError::PathEscape(entry.path().display().to_string()))?;
            let dest = self.path.join(rel);
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::copy(entry.path(), dest)?;
        }
        Ok(())
    }

    pub fn import_file(
        &self,
        vfs: &Vfs,
        staged: &Path,
        vfs_path: &str,
        max_bytes: usize,
    ) -> Result<u64> {
        if !staged.exists() {
            return Err(OsMiniError::NotFound(format!(
                "adapter output missing: {}",
                staged.display()
            )));
        }
        let data = fs::read(staged)?;
        if data.len() > max_bytes {
            return Err(OsMiniError::Limit(format!(
                "adapter output exceeds {max_bytes} bytes"
            )));
        }
        vfs.write(vfs_path, &data)?;
        Ok(data.len() as u64)
    }

    pub fn import_outputs(
        &self,
        vfs: &Vfs,
        outputs: &[String],
        max_bytes: usize,
    ) -> Result<Vec<String>> {
        let mut imported = Vec::new();
        for output in outputs {
            let rel = sanitize_rel(output)?;
            let staged = self.path.join(&rel);
            if staged.is_file() {
                self.import_file(vfs, &staged, output, max_bytes)?;
                imported.push(output.replace('\\', "/"));
            }
        }
        Ok(imported)
    }

    pub fn collect_new_files(&self, before: &[PathBuf]) -> Vec<PathBuf> {
        let mut files = Vec::new();
        for entry in WalkDir::new(&self.path).into_iter().filter_map(|e| e.ok()) {
            if entry.file_type().is_file() && !before.iter().any(|p| p == entry.path()) {
                files.push(entry.path().to_path_buf());
            }
        }
        files
    }

    pub fn snapshot_files(&self) -> Vec<PathBuf> {
        WalkDir::new(&self.path)
            .into_iter()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_type().is_file())
            .map(|e| e.path().to_path_buf())
            .collect()
    }
}

impl Drop for StageDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn stages_and_imports_vfs_files() {
        let home = tempdir().unwrap();
        let vfs = Vfs::open(home.path().join("session")).unwrap();
        vfs.write("in/scene.txt", b"blend-bytes").unwrap();
        let stage = StageDir::create(home.path()).unwrap();
        let staged = stage.stage_file(&vfs, "in/scene.txt").unwrap();
        assert_eq!(fs::read(&staged).unwrap(), b"blend-bytes");
        fs::write(stage.path.join("out.png"), b"PNGDATA").unwrap();
        stage
            .import_file(&vfs, &stage.path.join("out.png"), "renders/out.png", 1024)
            .unwrap();
        assert_eq!(vfs.read("renders/out.png").unwrap(), b"PNGDATA");
    }
}
