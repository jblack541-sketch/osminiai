//! Shared binary transfer boundary. Never interpret a remote filename as a path.
use crate::{host, vfs::Vfs, OsMiniError as E, Result};
use std::{
    io::Read,
    path::{Path, PathBuf},
};

pub const MAX: usize = 16 * 1024 * 1024;

pub fn validate(path: &str) -> Result<()> {
    for part in path.split('/') {
        let stem = part.split('.').next().unwrap().trim_end().to_uppercase();
        if part.is_empty()
            || part.trim() != part
            || part.ends_with('.')
            || part.contains(['\\', ':', '*', '?', '"', '<', '>', '|'])
            || part.chars().any(char::is_control)
            || matches!(
                stem.as_str(),
                "NUL" | "AUX" | "PRN" | "CON" | "CONIN$" | "CONOUT$"
            )
            || ["COM", "LPT"].iter().any(|p| {
                stem.strip_prefix(p)
                    .is_some_and(|s| s.chars().count() == 1 && s.chars().all(char::is_numeric))
            })
        {
            return Err(E::PathEscape(path.into()));
        }
    }
    Ok(())
}

// A hard link can give a workspace file a second name outside the checked tree.
pub(crate) fn reject_hardlinks(path: &Path) -> Result<()> {
    let _meta = match path.metadata() {
        Ok(m) if m.is_file() => m,
        Ok(_) => return Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    #[cfg(unix)]
    let links = std::os::unix::fs::MetadataExt::nlink(&_meta);
    #[cfg(windows)]
    let links = {
        use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
        use windows_sys::Win32::Storage::FileSystem::{GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION};
        let file = std::fs::File::options().access_mode(0).open(path)?;
        // SAFETY: the handle stays open and the API initializes info on success.
        unsafe {
            let mut info: BY_HANDLE_FILE_INFORMATION = std::mem::zeroed();
            if GetFileInformationByHandle(file.as_raw_handle(), &mut info) == 0 {
                return Err(std::io::Error::last_os_error().into());
            }
            info.nNumberOfLinks
        }
    };
    if links != 1 {
        return Err(E::PathEscape(path.display().to_string()));
    }
    Ok(())
}

pub fn resolve(home: &Path, vfs: &Vfs, path: &str, workspace_only: bool) -> Result<PathBuf> {
    validate(path)?;
    if let Some(rest) = path.strip_prefix("mounts/") {
        if workspace_only {
            return Err(E::Permission("workspace output required".into()));
        }
        let (alias, rel) = rest
            .split_once('/')
            .ok_or_else(|| E::Invalid(path.into()))?;
        let policy = host::load(home)?;
        return host::checked(&policy.project(home, alias)?.root, Path::new(rel));
    }
    if path == "mounts" {
        return Err(E::PathEscape(path.into()));
    }
    let root = vfs.workspace();
    let parent = root.parent().unwrap().canonicalize()?;
    host::checked(
        &host::checked(&parent, Path::new("workspace"))?,
        Path::new(path),
    )
}

pub fn source(home: &Path, vfs: &Vfs, path: &str) -> Result<PathBuf> {
    let file = resolve(home, vfs, path, false)?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.len() > MAX as u64 {
        return Err(E::Limit(format!("expected regular file up to {MAX} bytes")));
    }
    Ok(file)
}

pub fn read(home: &Path, vfs: &Vfs, path: &str) -> Result<Vec<u8>> {
    let mut b = Vec::new();
    std::fs::File::open(source(home, vfs, path)?)?
        .take(MAX as u64 + 1)
        .read_to_end(&mut b)?;
    check(b.len(), MAX)?;
    Ok(b)
}

pub fn check(len: usize, max: usize) -> Result<()> {
    if len > max {
        return Err(E::Limit(format!("transfer exceeds {max} bytes")));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn paths_and_limits() {
        let t = tempfile::tempdir().unwrap();
        let h = t.path();
        let v = Vfs::open(h).unwrap();
        for p in [
            "",
            "../file",
            "a/../x",
            "/a",
            "C:/file",
            "a\\..\\x",
            "x:foo",
            "aux.txt",
            "a/COM1",
            "a/.. ",
            "mounts/no/file",
        ] {
            assert!(resolve(h, &v, p, false).is_err(), "{p}");
        }
        v.write("a/bin", &[0, 255]).unwrap();
        assert_eq!(read(h, &v, "a/bin").unwrap(), [0, 255]);
        std::fs::File::create(v.workspace().join("big"))
            .unwrap()
            .set_len(MAX as u64 + 1)
            .unwrap();
        assert!(source(h, &v, "big").is_err());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(h, v.workspace().join("link")).unwrap();
            assert!(resolve(h, &v, "link/new", true).is_err());
        }
    }
}
