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

fn remove(path: &Path) {
    if path.is_dir() {
        let _ = fs::remove_dir_all(path);
    } else {
        let _ = fs::remove_file(path);
    }
}

// Keep every original until the entire batch commits. Restore stages too,
// so a sharing violation can defer the exact same batch.
fn swap_all(files: &[(PathBuf, PathBuf)]) -> std::result::Result<(), (PathBuf, std::io::Error)> {
    let mut backups = Vec::new();
    let mut installed = 0;
    let attempt = (|| {
        for (target, _) in files {
            let old = old_name(target);
            match move_file(target, &old) {
                Ok(()) => backups.push((target, old)),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                Err(e) => return Err((target.clone(), e)),
            }
        }
        for (target, stage) in files {
            move_file(stage, target).map_err(|e| (target.clone(), e))?;
            installed += 1;
        }
        Ok(())
    })();
    if let Err((path, err)) = attempt {
        let mut failures = Vec::new();
        for (target, stage) in files[..installed].iter().rev() {
            if let Err(e) = move_file(target, stage) {
                failures.push(format!("{}: {e}", target.display()));
            }
        }
        for (target, old) in backups.into_iter().rev() {
            if let Err(e) = move_file(&old, target) {
                failures.push(format!("{}: {e}", old.display()));
            }
        }
        if failures.is_empty() {
            return Err((path, err));
        }
        return Err((
            path,
            std::io::Error::other(format!("{err}; rollback failed: {}", failures.join(", "))),
        ));
    }
    for (_, old) in backups {
        remove(&old);
    }
    Ok(())
}

#[cfg(test)]
fn swap(target: &Path, stage: &Path) -> std::io::Result<()> {
    swap_all(&[(target.into(), stage.into())]).map_err(|(_, e)| e)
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
pub(super) struct Batch {
    repair_failure: Option<PathBuf>,
    paths: Vec<(PathBuf, PathBuf)>,
    files: Vec<tempfile::TempPath>,
    dirs: Vec<tempfile::TempDir>,
}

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
        self.paths.push((target, staged.to_path_buf()));
        self.files.push(staged);
        Ok(())
    }

    fn browser(&mut self, source: &Path, dir: &Path) -> Result<()> {
        use std::os::windows::fs::MetadataExt;
        validate_browser(source)?;
        let target = dir.join("osminibrowser");
        let stage = tempfile::tempdir_in(dir)?;
        for root in [target.as_path(), source] {
            if !root.try_exists()? {
                continue;
            }
            for entry in walkdir::WalkDir::new(root).follow_root_links(false) {
                let entry = entry.map_err(std::io::Error::from)?;
                let rel = entry.path().strip_prefix(root).unwrap();
                if !allowed(rel)
                    || fs::symlink_metadata(entry.path())?.file_attributes() & 0x400 != 0
                {
                    return Err(OsMiniError::Invalid(format!(
                        "Protected browser path: {}",
                        entry.path().display()
                    )));
                }
                if root == source && entry.depth() > 0 {
                    let dest = stage.path().join(rel);
                    if entry.file_type().is_dir() {
                        fs::create_dir(dest)?;
                    } else {
                        fs::copy(entry.path(), dest)?;
                    }
                }
            }
        }
        self.paths.push((target, stage.path().into()));
        self.dirs.push(stage);
        Ok(())
    }

    pub(super) fn finish(self, relaunch: bool) -> Result<bool> {
        match swap_all(&self.paths) {
            Ok(()) => Ok(false),
            Err((path, e)) if failure(&path, &e) == Failure::InUse => self.defer(relaunch, &path),
            Err((path, e)) => Err(error(&path, e)),
        }
    }

    fn defer(self, relaunch: bool, locked: &Path) -> Result<bool> {
        use std::os::windows::process::CommandExt;
        use std::process::{Command, Stdio};
        let files = self
            .paths
            .iter()
            .map(|(target, stage)| {
                json!({
                    "target":target,
                    "stage":stage,
                    "directory":stage.is_dir(),
                    "old":old_name(target)
                })
            })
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
        let exe = std::env::current_exe()?;
        let cwd = exe.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| PathBuf::from("."));
        let job = json!({"repairFailure":self.repair_failure,"files":files,"parent":std::process::id(),"exe":exe,"restart":relaunch,"arguments":arguments,"cwd":cwd});
        let shell =
            PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into()))
                .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
        let launch_error = |e| {
            OsMiniError::Other(format!(
                "{} is in use by another program and OSminiAI could not start the update helper ({e}). Download the update from {RELEASES_PAGE}",
                locked.display()
            ))
        };
        // A worker in Start-Process -Wait's job can hold up the very
        // caller that releases the lock. Never fall back to an attached child.
        use base64::{engine::general_purpose::STANDARD, Engine};
        use windows_sys::Win32::System::{
            JobObjects::IsProcessInJob,
            Threading::{GetCurrentProcess, CREATE_NO_WINDOW},
        };
        let mut in_job = 0;
        let known =
            unsafe { IsProcessInJob(GetCurrentProcess(), std::ptr::null_mut(), &mut in_job) };
        let brokered = known == 0 || in_job != 0;
        let handoff = tempfile::tempdir()?;
        let path = handoff.path().join("job.json");
        fs::write(&path, job.to_string())?;
        let encode = |s: &str| {
            STANDARD.encode(
                s.encode_utf16()
                    .flat_map(u16::to_le_bytes)
                    .collect::<Vec<_>>(),
            )
        };
        let worker = encode(&format!(
            "$path = [Text.Encoding]::Unicode.GetString([Convert]::FromBase64String('{}'))\n{}",
            encode(&path.to_string_lossy()),
            include_str!("swap.ps1")
        ));
        let mut command = Command::new(shell);
        command
            .creation_flags(CREATE_NO_WINDOW)
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-WindowStyle",
                "Hidden",
                "-EncodedCommand",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let error_path = handoff.path().join("launch-error");
        if brokered {
            command
                .env("OSMINIAI_LAUNCH_ERROR", &error_path)
                .env("OSMINIAI_WORKER", worker)
                .arg(encode(include_str!("launch.ps1")));
        } else {
            command.arg(worker);
        }
        let mut child = command.spawn().map_err(launch_error)?;
        let ready = handoff.path().join("ready");
        let start = std::time::Instant::now();
        loop {
            if let Some(status) = child.try_wait()? {
                if !brokered || !status.success() {
                    let detail = fs::read_to_string(&error_path)
                        .unwrap_or_else(|_| format!("helper launch: {status}"));
                    return Err(launch_error(std::io::Error::other(detail)));
                }
            }
            if ready.try_exists()? {
                // Only the acknowledged worker may touch the staged files.
                // A late WMI launch after timeout never gets this signal.
                fs::rename(&ready, handoff.path().join("go"))?;
                let _ = handoff.keep();
                break;
            }
            if start.elapsed() >= Duration::from_secs(30) {
                let _ = child.kill();
                let _ = child.wait();
                return Err(launch_error(std::io::Error::other(
                    "helper acknowledgement timed out",
                )));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        for dir in self.dirs {
            let _ = dir.keep();
        }
        for mut tmp in self.files {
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
            if !matches!(subsystem(entry.path()), Ok(2 | 3)) {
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
    let root = cli.parent().unwrap();
    let files = programs(root, current)?;
    let dir = current.parent().unwrap();
    let mut batch = Batch::default();
    let browser = root.join("osminibrowser");
    if browser.is_dir() && !invalid_browser(&browser) {
        batch.browser(&browser, dir)?;
    }
    for (source, target) in files {
        batch.replace(&target, &fs::read(source)?)?;
    }
    for (source, dest) in super::release_updates(cli, current)? {
        let rel = dest
            .strip_prefix(dir)
            .unwrap_or(&dest)
            .to_string_lossy()
            .replace('\\', "/");
        let name = dest
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if matches!(
            name.as_str(),
            "osminiai.exe" | "osminiai-desktop.exe" | "osminiai-tailnet.exe"
        ) || rel.starts_with("osminibrowser/")
        {
            continue;
        }
        batch.replace(&dest, &fs::read(source)?)?;
    }
    batch.finish(relaunch)
}

// The linker marks the desktop binary IMAGE_SUBSYSTEM_WINDOWS_GUI (2)
// and the CLI WINDOWS_CUI (3), even when both use desktop-gui.
fn subsystem(path: &Path) -> std::io::Result<u16> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = File::open(path)?;
    let mut dos = [0; 64];
    file.read_exact(&mut dos)?;
    let offset = u32::from_le_bytes(dos[60..].try_into().unwrap());
    file.seek(SeekFrom::Start(offset.into()))?;
    let mut pe = [0; 94];
    file.read_exact(&mut pe)?;
    if &dos[..2] != b"MZ" || &pe[..4] != b"PE\0\0" {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    Ok(u16::from_le_bytes([pe[92], pe[93]]))
}

enum RepairGuard {
    Running,
    Backoff,
    Acquired(File),
}

// The file may outlive the download, but its OS lock cannot. The worker
// opens a separate exclusive handle before signalling ready, overlapping
// this lock until the parent exits.
fn repair_guard(dir: &Path, failure: &Path) -> std::io::Result<RepairGuard> {
    let open = |name: &str| {
        fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(dir.join(name))
    };
    let lock = open(".osminiai-repair.lock")?;
    match lock.try_lock() {
        Ok(()) => (),
        Err(std::fs::TryLockError::WouldBlock) => return Ok(RepairGuard::Running),
        Err(std::fs::TryLockError::Error(e)) => return Err(e),
    }
    #[cfg(windows)]
    if let Err(e) = open(".osminiai-repair-worker.lock") {
        if e.raw_os_error() == Some(32) {
            return Ok(RepairGuard::Running);
        }
        return Err(e);
    }
    if failure.try_exists()?
        && failure
            .metadata()?
            .modified()?
            .elapsed()
            .is_ok_and(|age| age < Duration::from_secs(30))
    {
        return Ok(RepairGuard::Backoff);
    }
    Ok(RepairGuard::Acquired(lock))
}

fn verify_repair(dir: &Path, desktop: bool, browser: bool) -> Result<()> {
    if desktop && subsystem(&dir.join(PROGRAMS[1]))? != 2 {
        return Err(OsMiniError::Invalid(
            "Expected a GUI desktop executable".into(),
        ));
    }
    if browser {
        validate_browser(&dir.join("osminibrowser"))?;
    }
    Ok(())
}

#[cfg(windows)]
pub async fn startup_repair() -> bool {
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let Some(dir) = exe.parent() else {
        return false;
    };
    let name = exe.file_name().unwrap().to_string_lossy();
    let log = |message: &str| {
        let message = format!("{message} (exe={name})");
        eprintln!("OSminiAI repair: {message}");
        if let Ok(mut file) = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join("osminiai-update.log"))
        {
            let _ = writeln!(file, "{} repair: {message}", chrono::Utc::now());
        }
    };
    if std::env::var_os("OSMINIAI_NO_REPAIR").as_deref() == Some(std::ffi::OsStr::new("1")) {
        log("skipped: OSMINIAI_NO_REPAIR");
        return false;
    }
    match repair(&exe, dir, &log).await {
        Ok(exit) => exit,
        Err(e) => {
            log(&format!("failed: {e}"));
            false
        }
    }
}

#[cfg(windows)]
async fn repair(exe: &Path, dir: &Path, log: &dyn Fn(&str)) -> Result<bool> {
    let desktop = dir.join(PROGRAMS[1]);
    let browser = dir.join("osminibrowser");
    let broken_desktop = matches!(subsystem(&desktop), Ok(3));
    let broken_browser = browser.is_dir() && validate_browser(&browser).is_err();
    if !broken_desktop && !broken_browser {
        return Ok(false);
    }
    let tag = format!("v{}", current_version());
    // Ignore legacy empty stamps, which were written before downloading.
    let failure = dir.join(format!(".osminiai-repair-{tag}.failed"));
    let _lock = match repair_guard(dir, &failure)? {
        RepairGuard::Running => {
            log("skipped: another repair is running");
            // Don't keep the image locked while the worker tries to replace it.
            return Ok(true);
        }
        RepairGuard::Backoff => {
            log("skipped: 30 second backoff after failure");
            return Ok(false);
        }
        RepairGuard::Acquired(lock) => lock,
    };
    let broken_desktop = broken_desktop && matches!(subsystem(&desktop), Ok(3));
    let broken_browser = broken_browser && validate_browser(&browser).is_err();
    if !broken_desktop && !broken_browser {
        log("skipped: already repaired");
        return Ok(false);
    }
    let result = async {
        log(&format!(
            "restoring {tag} (desktop={broken_desktop}, browser={broken_browser})"
        ));
        let api = format!(
            "{}/tags/{tag}",
            latest_release_url().trim_end_matches("/latest")
        );
        let info = fetch_latest_release(&api)
            .await
            .map_err(|e| OsMiniError::Other(format!("release fetch: {e}")))?;
        if info.tag != tag {
            return Err(OsMiniError::Invalid("Unexpected repair release tag".into()));
        }
        let work = tempfile::tempdir()?;
        let archive = download_verified_archive(&info, work.path(), |_, _| {})
            .await
            .map_err(|e| OsMiniError::Other(format!("archive download: {e}")))?;
        let cli = extract_osminiai_binary(&archive.archive_path, &work.path().join("release"))?;
        let root = cli.parent().unwrap();
        let mut batch = Batch::default();
        batch.repair_failure = Some(failure.clone());
        if broken_browser {
            batch.browser(&root.join("osminibrowser"), dir)?;
        }
        if broken_desktop {
            let source = root.join(PROGRAMS[1]);
            if subsystem(&source)? != 2 {
                return Err(OsMiniError::Invalid(
                    "Expected a GUI desktop executable".into(),
                ));
            }
            batch.replace(&desktop, &fs::read(source)?)?;
        }
        // Windows may allow renaming the running image. Even then, wait
        // for the old desktop to exit before launching its GUI replacement.
        let repairing_self = broken_desktop
            && exe
                .file_name()
                .unwrap()
                .eq_ignore_ascii_case(std::ffi::OsStr::new(PROGRAMS[1]));
        if repairing_self {
            batch.defer(true, exe)?;
        } else if !batch.finish(true)? {
            verify_repair(dir, broken_desktop, broken_browser)
                .map_err(|e| OsMiniError::Other(format!("verification after swap: {e}")))?;
            log("repair complete");
            return Ok(false);
        }
        log("staged for repair and restart after exit");
        Ok(true)
    }
    .await;
    match result {
        Ok(exit) => Ok(exit),
        Err(e) => {
            log(&format!("failed: {e}"));
            if let Err(error) = fs::write(failure, b"failed") {
                log(&format!("failed to record backoff: {error}"));
            }
            Ok(false)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repair_retries_interrupted_downloads_but_serializes_live_attempts() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        fs::write(dir.join(".osminiai-repair-v1.9.12"), b"").unwrap();
        let failed = dir.join(".osminiai-repair-v1.9.12.failed");
        let guard = || repair_guard(dir, &failed).unwrap();
        let RepairGuard::Acquired(lock) = guard() else {
            panic!()
        };
        assert!(matches!(guard(), RepairGuard::Running));
        drop(lock);
        assert!(matches!(guard(), RepairGuard::Acquired(_)));
        fs::write(&failed, b"failed").unwrap();
        assert!(matches!(guard(), RepairGuard::Backoff));
    }

    // Exercise the actual job boundary. The locker only lets go once
    // Start-Process -Wait returns. The restarted test must survive the worker.
    #[cfg(windows)]
    #[test]
    fn deferred_swap_under_wait() {
        use std::os::windows::{fs::OpenOptionsExt, process::CommandExt};
        use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
        let exe = std::env::current_exe().unwrap();
        let root = exe.parent().unwrap();
        if exe.file_name().unwrap() == "swap-probe.exe" {
            let target = root.join("locked.exe");
            if fs::read(&target).unwrap() == b"new" {
                std::thread::sleep(Duration::from_secs(1));
                fs::write(root.join("restarted"), b"ok").unwrap();
            } else {
                let mut batch = Batch::default();
                batch.replace(&root.join("first.exe"), b"new").unwrap();
                batch.replace(&target, b"new").unwrap();
                assert!(batch.finish(true).unwrap());
            }
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let probe = root.join("swap-probe.exe");
        fs::copy(exe, &probe).unwrap();
        let target = root.join("locked.exe");
        let first = root.join("first.exe");
        fs::write(&target, b"old").unwrap();
        fs::write(&first, b"old").unwrap();
        let lock = File::options()
            .read(true)
            .share_mode(1)
            .open(&target)
            .unwrap();
        let start = std::time::Instant::now();
        let status = std::process::Command::new("powershell.exe")
            .creation_flags(CREATE_NO_WINDOW)
            .env("SWAP_PROBE", probe)
            .args(["-NoProfile", "-NonInteractive", "-Command",
                "$ErrorActionPreference='Stop'; $p=Start-Process -WindowStyle Hidden -Wait -PassThru -FilePath $env:SWAP_PROBE -ArgumentList deferred_swap_under_wait; exit $p.ExitCode"])
            .status().unwrap();
        assert!(status.success());
        assert!(start.elapsed() < Duration::from_secs(45));
        std::thread::sleep(Duration::from_secs(2));
        assert_eq!(fs::read(&target).unwrap(), b"old");
        drop(lock);
        let log = root.join("osminiai-update.log");
        for _ in 0..200 {
            if root.join("restarted").exists() {
                assert_eq!(fs::read(first).unwrap(), b"new");
                assert_eq!(fs::read(target).unwrap(), b"new");
                assert!(fs::read_to_string(log)
                    .unwrap()
                    .contains("backup locked.exe"));
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        panic!("missing restart: {:?}", fs::read_to_string(log));
    }

    #[test]
    fn completed_repair_requires_gui_and_valid_browser() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let desktop = dir.join(PROGRAMS[1]);
        let browser = dir.join("osminibrowser");
        fs::create_dir(&browser).unwrap();
        fs::write(&desktop, pe_image(3)).unwrap();
        assert!(verify_repair(dir, true, false).is_err());
        fs::write(&desktop, pe_image(2)).unwrap();
        assert!(verify_repair(dir, true, true).is_err());
        fs::write(browser.join("headless_shell.exe"), pe_image(3)).unwrap();
        verify_repair(dir, true, true).unwrap();
    }

    fn pe_image(kind: u8) -> [u8; 158] {
        let mut image = [0; 158];
        image[..2].copy_from_slice(b"MZ");
        image[60] = 64;
        image[64..66].copy_from_slice(b"PE");
        image[156] = kind;
        image
    }

    #[test]
    fn desktop_subsystem_distinguishes_cli() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(PROGRAMS[1]);
        for kind in [2, 3] {
            let image = pe_image(kind);
            fs::write(&path, image).unwrap();
            assert_eq!(subsystem(&path).unwrap(), kind as u16);
        }
    }

    #[test]
    fn browser_and_program_commit_or_rollback_together() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let browser = root.join("osminibrowser");
        let next = root.join("next");
        let exe = root.join(PROGRAMS[0]);
        let stage = root.join("stage");
        for path in [&browser, &next] {
            fs::create_dir(path).unwrap();
        }
        fs::write(browser.join("linux.so"), b"old").unwrap();
        fs::write(next.join("headless_shell.exe"), b"MZ").unwrap();
        fs::write(&exe, b"before").unwrap();
        let files = [
            (browser.clone(), next.clone()),
            (exe.clone(), stage.clone()),
        ];
        assert!(swap_all(&files).is_err());
        assert!(browser.join("linux.so").exists());
        assert_eq!(fs::read(&exe).unwrap(), b"before");
        fs::write(stage, b"after").unwrap();
        swap_all(&files).unwrap();
        assert!(!browser.join("linux.so").exists());
        assert!(browser.join("headless_shell.exe").exists());
        assert_eq!(fs::read(exe).unwrap(), b"after");
        assert_eq!(fs::read_dir(root).unwrap().count(), 2);
    }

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
            fs::write(root.join(shell), b"MZ").unwrap();
            assert!(validate_browser(root).is_err());
            fs::write(root.join(shell), pe_image(3)).unwrap();
            assert!(validate_browser(root).is_ok());
            fs::remove_file(root.join(shell)).unwrap();
        }
        fs::write(root.join("headless_shell.exe"), pe_image(3)).unwrap();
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
