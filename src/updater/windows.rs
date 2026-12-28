use super::*;

const PROGRAMS: [&str; 3] = [
    "osminiai.exe",
    "OSminiAI-Desktop.exe",
    "osminiai-tailnet.exe",
];

#[derive(Debug, PartialEq)]
enum Failure {
    ReadOnly,
    InUse,
    Other,
}

fn classify(code: Option<i32>, readonly: bool) -> Failure {
    match code {
        Some(5) if readonly => Failure::ReadOnly,
        Some(5 | 32 | 33) => Failure::InUse,
        _ => Failure::Other,
    }
}

fn old_name(path: &Path) -> PathBuf {
    use std::sync::atomic::AtomicU64;
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let mut name = path.as_os_str().to_owned();
    name.push(format!(
        ".old-{}-{}-{}",
        chrono::Utc::now().timestamp_millis(),
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    name.into()
}

fn allowed(path: &Path) -> bool {
    path.iter().all(|part| {
        let name = part.to_string_lossy().to_ascii_lowercase();
        !matches!(
            name.as_str(),
            ".osminiai" | "skills" | "free-ai-stack" | ".env" | ".."
        ) && !name.starts_with(".env.")
            && !name.ends_with(".key")
            && !name.contains(':')
            && !name.ends_with([' ', '.'])
    })
}

fn stale(relative: &Path) -> bool {
    let Some(name) = relative.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    let name = name.to_ascii_lowercase();
    let base = if let Some(base) = name.strip_suffix(".old") {
        base
    } else if let Some((base, suffix)) = name.rsplit_once(".old-") {
        if !matches!(suffix.split('-').count(), 2 | 3)
            || !suffix
                .split('-')
                .all(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
        {
            return false;
        }
        base
    } else {
        return false;
    };
    if base.is_empty() || !allowed(&relative.with_file_name(base)) {
        return false;
    }
    if relative.components().count() == 1 {
        PROGRAMS.iter().any(|p| p.eq_ignore_ascii_case(base))
    } else {
        relative.starts_with("osminibrowser")
    }
}

pub(super) fn cleanup(dir: &Path) {
    let mut groups = std::collections::HashMap::<PathBuf, Vec<_>>::new();
    for entry in walkdir::WalkDir::new(dir)
        .follow_root_links(false)
        .into_iter()
        .filter_entry(|e| {
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                if !e.metadata().is_ok_and(|m| m.file_attributes() & 0x400 == 0) {
                    return false;
                }
            }
            let rel = e.path().strip_prefix(dir).unwrap();
            e.depth() == 0
                || ((!e.file_type().is_dir() || rel.starts_with("osminibrowser")) && allowed(rel))
        })
        .flatten()
    {
        let rel = entry.path().strip_prefix(dir).unwrap();
        if entry.file_type().is_file() && stale(rel) {
            let name = entry.file_name().to_string_lossy();
            let pos = name.to_ascii_lowercase().rfind(".old").unwrap();
            let target = entry.path().with_file_name(&name[..pos]);
            // Renaming preserves the original binary's modification time.
            let timestamp = name[pos + 4..]
                .split('-')
                .nth(1)
                .and_then(|n| n.parse::<u128>().ok())
                .or_else(|| {
                    let modified = entry.metadata().ok()?.modified().ok()?;
                    Some(
                        modified
                            .duration_since(std::time::UNIX_EPOCH)
                            .ok()?
                            .as_millis(),
                    )
                });
            let counter = name.rsplit('-').next().and_then(|n| n.parse::<u64>().ok());
            groups
                .entry(target)
                .or_default()
                .push((timestamp, counter, entry.into_path()));
        }
    }
    for (target, backups) in groups {
        if matches!(target.try_exists(), Ok(false)) {
            if let Some((_, _, newest)) = backups.iter().max() {
                let _ = move_file(newest, &target);
            }
            // Keep the other recovery copies until the next startup.
            continue;
        }
        for (_, _, backup) in backups {
            if target.is_file() {
                let _ = fs::remove_file(backup);
            }
        }
    }
}

// MoveFileW, unlike std::fs::rename on Windows, never replaces a collision.
#[cfg(windows)]
fn move_file(from: &Path, to: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    let wide = |p: &Path| {
        p.as_os_str()
            .encode_wide()
            .chain(Some(0))
            .collect::<Vec<_>>()
    };
    if unsafe {
        windows_sys::Win32::Storage::FileSystem::MoveFileW(wide(from).as_ptr(), wide(to).as_ptr())
    } == 0
    {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(not(windows))]
use std::fs::rename as move_file;

fn swap(target: &Path, staged: &Path) -> std::io::Result<()> {
    let old = loop {
        let old = old_name(target);
        if old.try_exists()? {
            continue;
        }
        match move_file(target, &old) {
            Ok(()) => break old,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return move_file(staged, target),
            Err(e) => return Err(e),
        }
    };
    if let Err(e) = move_file(staged, target) {
        move_file(&old, target).map_err(|rollback| {
            std::io::Error::other(format!(
                "install failed ({e}), could not restore {} ({rollback})",
                old.display()
            ))
        })?;
        return Err(e);
    }
    let _ = fs::remove_file(old);
    Ok(())
}

#[cfg(windows)]
fn failure(path: &Path, err: &std::io::Error) -> Failure {
    classify(
        err.raw_os_error(),
        path.metadata()
            .is_ok_and(|m| m.is_file() && m.permissions().readonly()),
    )
}

#[cfg(windows)]
pub(super) fn error(path: &Path, err: std::io::Error) -> OsMiniError {
    let detail = match failure(path, &err) {
        Failure::ReadOnly => "the file is read-only",
        Failure::InUse if path.is_file() || matches!(err.raw_os_error(), Some(32 | 33)) => {
            "the file may be in use by another program or access was denied"
        }
        _ if err.kind() == std::io::ErrorKind::PermissionDenied => {
            "access to the installation folder was denied"
        }
        _ => "the installation failed",
    };
    let msg = format!(
        "Could not update {} because {detail} ({err}). Download the new version from {RELEASES_PAGE}",
        path.display()
    );
    if err.kind() == std::io::ErrorKind::PermissionDenied {
        OsMiniError::Permission(msg)
    } else {
        OsMiniError::Other(msg)
    }
}

#[cfg(windows)]
#[derive(Default)]
pub(super) struct Batch(Vec<(PathBuf, tempfile::TempPath)>);

#[cfg(windows)]
impl Batch {
    pub(super) fn replace(&mut self, target: &Path, bytes: &[u8]) -> Result<()> {
        let target = std::path::absolute(target)?;
        let dir = target.parent().unwrap();
        fs::create_dir_all(dir).map_err(|e| error(dir, e))?;
        if let Ok(meta) = fs::symlink_metadata(&target) {
            if !meta.is_file() {
                return Err(OsMiniError::Invalid(format!(
                    "Expected a program file at {}",
                    target.display()
                )));
            }
            if meta.permissions().readonly() {
                return Err(error(&target, std::io::Error::from_raw_os_error(5)));
            }
        }
        let mut tmp = tempfile::NamedTempFile::new_in(dir).map_err(|e| error(dir, e))?;
        tmp.write_all(bytes)
            .and_then(|_| tmp.as_file().sync_all())
            .map_err(|e| error(dir, e))?;
        // Clear FILE_ATTRIBUTE_TEMPORARY before moving this file into service.
        let path = tmp
            .into_temp_path()
            .keep()
            .map_err(|e| error(dir, e.error))?;
        let staged = tempfile::TempPath::try_from_path(path)?;
        match swap(&target, &staged) {
            Ok(()) => (),
            Err(e) if failure(&target, &e) == Failure::InUse && !target.is_dir() => {
                self.0.push((target, staged))
            }
            Err(e) => return Err(error(&target, e)),
        }
        Ok(())
    }

    pub(super) fn finish(self, relaunch: bool) -> Result<bool> {
        use std::io::Read;
        use std::os::windows::process::CommandExt;
        use std::process::{Command, Stdio};
        if self.0.is_empty() {
            return Ok(false);
        }
        let files = self
            .0
            .iter()
            .map(|(target, tmp)| json!({"target":target,"stage":tmp.to_path_buf()}))
            .collect::<Vec<_>>();
        let arguments = std::env::args_os()
            .skip(1)
            .map(|arg| {
                let mut quoted = String::from("\"");
                let mut slashes = 0;
                for c in arg.to_string_lossy().chars() {
                    if c == '\\' {
                        slashes += 1;
                        continue;
                    }
                    quoted.push_str(&"\\".repeat(if c == '"' { 2 * slashes + 1 } else { slashes }));
                    quoted.push(c);
                    slashes = 0;
                }
                quoted.push_str(&"\\".repeat(2 * slashes));
                quoted.push('"');
                quoted
            })
            .collect::<Vec<_>>()
            .join(" ");
        let job = json!({"files":files,"parent":std::process::id(),"exe":std::env::current_exe()?,"restart":relaunch,"arguments":arguments});
        let shell =
            PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into()))
                .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
        let launch_error = |e| {
            OsMiniError::Other(format!(
                "{} is in use by another program and OSminiAI could not start the update helper ({e}). Download the update from {RELEASES_PAGE}",
                self.0[0].0.display()
            ))
        };
        // Spawn outside the managed process tree. Fail before handoff if
        // an enclosing job forbids breakaway.
        use windows_sys::Win32::System::Threading::{CREATE_BREAKAWAY_FROM_JOB, CREATE_NO_WINDOW};
        let mut child = Command::new(shell)
            .creation_flags(CREATE_NO_WINDOW | CREATE_BREAKAWAY_FROM_JOB)
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                include_str!("swap.ps1"),
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(launch_error)?;
        child
            .stdin
            .take()
            .unwrap()
            .write_all(job.to_string().as_bytes())
            .map_err(launch_error)?;
        // Do not shut down unless the helper has parsed the complete job.
        let mut ready = [0];
        child
            .stdout
            .take()
            .unwrap()
            .read_exact(&mut ready)
            .map_err(launch_error)?;
        if ready != [1] {
            let _ = child.kill();
            return Err(launch_error(std::io::Error::other(
                "invalid helper response",
            )));
        }
        for (_, mut tmp) in self.0 {
            tmp.disable_cleanup(true);
        }
        Ok(true)
    }
}

fn programs(root: &Path, current: &Path) -> Result<Vec<(PathBuf, PathBuf)>> {
    let active = PROGRAMS
        .into_iter()
        .find(|name| {
            current
                .file_name()
                .is_some_and(|n| n.eq_ignore_ascii_case(std::ffi::OsStr::new(name)))
        })
        .ok_or_else(|| OsMiniError::Invalid("Unknown Windows update target".into()))?;
    let mut files = Vec::new();
    // Swap the running program last, after checking all required sources.
    for name in PROGRAMS
        .into_iter()
        .filter(|n| *n != active)
        .chain([active])
    {
        let source = root.join(name);
        if !source.is_file() && name != active && name != PROGRAMS[0] {
            continue;
        }
        if !source.is_file() || source.metadata()?.len() == 0 {
            return Err(OsMiniError::Invalid(format!(
                "Missing or empty update file {name}"
            )));
        }
        files.push((source, current.with_file_name(name)));
    }
    Ok(files)
}

fn validate_browser(browser: &Path) -> Result<()> {
    use std::io::Read;
    let mut shell = false;
    for entry in walkdir::WalkDir::new(browser).follow_root_links(false) {
        let entry = entry.map_err(std::io::Error::from)?;
        if entry.file_type().is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        let mut magic = Vec::new();
        if entry.file_type().is_file() {
            fs::File::open(entry.path())?
                .take(4)
                .read_to_end(&mut magic)?;
        }
        if !entry.file_type().is_file()
            || name.ends_with(".so")
            || name.contains(".so.")
            || magic == b"\x7fELF"
        {
            return Err(OsMiniError::Invalid(format!(
                "Unexpected Windows browser file {}",
                entry.path().display()
            )));
        }
        if entry.depth() == 1
            && matches!(
                name.as_str(),
                "headless_shell.exe" | "chrome-headless-shell.exe"
            )
        {
            if !magic.starts_with(b"MZ") {
                return Err(OsMiniError::Invalid(format!(
                    "Invalid Windows executable {name}"
                )));
            }
            shell = true;
        }
    }
    if !shell {
        return Err(OsMiniError::Invalid(
            "Missing Windows headless shell executable".into(),
        ));
    }
    Ok(())
}

#[cfg(windows)]
fn invalid_browser(browser: &Path) -> bool {
    if browser.exists() {
        if let Err(err) = validate_browser(browser) {
            eprintln!(
                "Skipping incompatible osminibrowser update, keeping installed browser: {err}"
            );
            return true;
        }
    }
    false
}

// A managed switch changes the entire current junction, including on rollback.
// Quarantine incompatible files and carry the working browser into that version.
#[cfg(windows)]
pub(crate) fn prepare_managed_browser(dest: &Path, current: &Path) -> Result<()> {
    let browser = dest.join("osminibrowser");
    if invalid_browser(&browser) {
        let previous = current.join("osminibrowser");
        let work = tempfile::tempdir_in(dest)?;
        let next = work.path().join("next");
        if previous.is_dir() && !invalid_browser(&previous) {
            for entry in walkdir::WalkDir::new(&previous).follow_root_links(false) {
                let entry = entry.map_err(std::io::Error::from)?;
                let path = next.join(entry.path().strip_prefix(&previous).unwrap());
                if entry.file_type().is_dir() {
                    fs::create_dir(&path)?;
                } else if entry.file_type().is_file() {
                    fs::copy(entry.path(), path)?;
                }
            }
        }
        fs::rename(&browser, work.path().join("rejected"))?;
        if next.exists() {
            fs::rename(next, browser)?;
        }
    }
    Ok(())
}

#[cfg(windows)]
pub(crate) fn bundle(cli: &Path, current: &Path, relaunch: bool) -> Result<bool> {
    use std::os::windows::fs::MetadataExt;
    let root = cli.parent().unwrap();
    let files = programs(root, current)?;
    let dir = current.parent().unwrap();
    let mut batch = Batch::default();
    let browser = root.join("osminibrowser");
    if browser.is_dir() && !invalid_browser(&browser) {
        for entry in walkdir::WalkDir::new(browser).follow_root_links(false) {
            let entry = entry.map_err(std::io::Error::from)?;
            let rel = entry.path().strip_prefix(root).unwrap();
            if !allowed(rel) {
                continue;
            }
            let dest = dir.join(rel);
            if fs::symlink_metadata(&dest).is_ok_and(|m| m.file_attributes() & 0x400 != 0) {
                return Err(OsMiniError::Invalid(format!(
                    "Refusing to update through a link at {}",
                    dest.display()
                )));
            }
            if entry.file_type().is_file() {
                batch.replace(&dest, &fs::read(entry.path())?)?;
            }
        }
    }
    for (source, target) in files {
        batch.replace(&target, &fs::read(source)?)?;
    }
    batch.finish(relaunch)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn programs_never_fall_back_to_cli() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for name in PROGRAMS {
            fs::write(root.join(name), name).unwrap();
        }
        for name in PROGRAMS {
            let current = Path::new("installed").join(name);
            let files = programs(root, &current).unwrap();
            assert_eq!(files.len(), 3);
            assert_eq!(files.last().unwrap().1, current);
            for (src, dst) in files {
                assert_eq!(src.file_name(), dst.file_name());
            }
        }
        assert!(programs(root, Path::new("renamed.exe")).is_err());
        for name in &PROGRAMS[1..] {
            fs::remove_file(root.join(name)).unwrap();
            assert!(programs(root, Path::new(name)).is_err());
        }
    }

    #[test]
    fn browser_checks_every_file_before_install() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        assert!(validate_browser(root).is_err());
        for shell in ["headless_shell.exe", "chrome-headless-shell.exe"] {
            fs::write(root.join(shell), b"bad").unwrap();
            assert!(validate_browser(root).is_err());
            fs::write(root.join(shell), b"MZ").unwrap();
            assert!(validate_browser(root).is_ok());
            fs::remove_file(root.join(shell)).unwrap();
        }
        fs::write(root.join("headless_shell.exe"), b"MZ").unwrap();
        fs::create_dir(root.join("bin")).unwrap();
        for (name, data) in [
            ("bin/x.so", "x"),
            ("bin/x.SO.1", "x"),
            ("bin/data", "\x7fELF"),
        ] {
            fs::write(root.join(name), data).unwrap();
            assert!(validate_browser(root).is_err());
            fs::remove_file(root.join(name)).unwrap();
        }
    }

    #[test]
    fn windows_errors() {
        assert_eq!(classify(Some(5), true), Failure::ReadOnly);
        for code in [5, 32, 33] {
            assert_eq!(classify(Some(code), false), Failure::InUse);
        }
        assert_eq!(classify(Some(2), true), Failure::Other);
        assert_eq!(classify(None, false), Failure::Other);
    }

    #[test]
    fn unique_backups() {
        let target = Path::new("osminiai.exe");
        let old = old_name(target);
        assert_ne!(old, old_name(target));
        assert_ne!(old, leftover_old_path(target));
        assert!(old.to_str().unwrap().starts_with("osminiai.exe.old-"));
        assert!(stale(&old));
    }

    #[test]
    fn only_program_backups() {
        for name in [
            "osminiai.exe.old",
            "OSminiAI-Desktop.exe.old-123-456",
            "osminiai-tailnet.exe.old-1-2-3",
            "osminibrowser/bin/runtime.dll.old-1-2",
        ] {
            assert!(stale(Path::new(name)), "{name}");
        }
        for name in [
            "other.exe.old",
            "osminiai.exe.old-notes",
            "skills/osminiai.exe.old",
            ".osminiai/osminiai.exe.old",
            "free-ai-stack/osminiai.exe.old",
            "osminibrowser/.env.old",
            "osminibrowser/.env.local.old-1-2",
            "osminibrowser/test.key.old",
            "osminibrowser/skills/test.old",
            "osminibrowser/.osminiai/x.old",
            "osminibrowser/runtime.dll",
        ] {
            assert!(!stale(Path::new(name)), "{name}");
        }
    }

    #[test]
    fn cleanup_recovers_newest_and_preserves_installed_files() {
        let dir = tempfile::tempdir().unwrap();
        for name in PROGRAMS
            .into_iter()
            .chain(["osminibrowser/bin/runtime.dll"])
        {
            let target = dir.path().join(name);
            fs::create_dir_all(target.parent().unwrap()).unwrap();
            let older = dir.path().join(format!("{name}.old-9-1"));
            let newest = dir.path().join(format!("{name}.old-10-1-0"));
            fs::write(&newest, b"newest").unwrap();
            fs::write(&older, b"older").unwrap();
            cleanup(dir.path());
            assert_eq!(fs::read(&target).unwrap(), b"newest");
            fs::write(&target, b"installed").unwrap();
            cleanup(dir.path());
            assert_eq!(fs::read(&target).unwrap(), b"installed");
            assert!(!older.exists());
            assert!(!newest.exists());
            let legacy = leftover_old_path(&target);
            fs::remove_file(&target).unwrap();
            fs::write(&legacy, b"legacy").unwrap();
            cleanup(dir.path());
            assert_eq!(fs::read(&target).unwrap(), b"legacy");
        }
    }

    #[test]
    fn swap_missing_target() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("osminiai.exe");
        let staged = dir.path().join("new");
        fs::write(&staged, b"update").unwrap();
        swap(&target, &staged).unwrap();
        assert_eq!(fs::read(target).unwrap(), b"update");
        assert!(!staged.exists());
    }

    #[test]
    fn swap_ignores_legacy_backup_and_rolls_back_missing_stage() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("osminiai.exe");
        let staged = dir.path().join("new");
        let legacy = leftover_old_path(&target);
        fs::write(&legacy, b"legacy").unwrap();
        fs::write(&target, b"before").unwrap();
        assert!(swap(&target, &staged).is_err());
        assert_eq!(fs::read(&target).unwrap(), b"before");
        fs::write(&staged, b"after").unwrap();
        swap(&target, &staged).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"after");
        assert_eq!(fs::read(legacy).unwrap(), b"legacy");
    }
}
