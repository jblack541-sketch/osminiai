//! Opt-in startup updates. Only the worker downloads. Only a foreground
//! startup consumes a completed stage, before parsing the user's command.
use crate::{updater::*, OsMiniError::Invalid, Result};
use serde::{Deserialize, Serialize};
use std::{
    env, fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc,
    time::{Duration, Instant},
};

const HEALTH_CHECK_TIMEOUT: Duration = Duration::from_secs(20);

fn output_matches_version(stdout: &str, expected_version: &str) -> bool {
    stdout
        .split_whitespace()
        .any(|tok| tok.trim_start_matches('v') == expected_version)
}

fn health_check_binary(
    bin: &Path,
    expected_version: Option<&str>,
    timeout: Duration,
) -> Result<()> {
    let mut cmd = Command::new(bin);
    cmd.arg("--version")
        .env("OSMINIAI_NO_UPDATE", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| Invalid(format!("Staged binary failed to launch: {e}")))?;

    let (tx, rx) = mpsc::channel();
    if let Some(mut stdout) = child.stdout.take() {
        std::thread::spawn(move || {
            let mut captured = Vec::new();
            let mut buf = [0u8; 512];
            while let Ok(n) = stdout.read(&mut buf) {
                if n == 0 {
                    break;
                }
                if captured.len() < 4096 {
                    let take = (4096 - captured.len()).min(n);
                    captured.extend_from_slice(&buf[..take]);
                }
            }
            let _ = tx.send(String::from_utf8_lossy(&captured).into_owned());
        });
    } else {
        let _ = tx.send(String::new());
    }

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(Invalid("Staged binary health check timed out".into()));
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(Invalid(format!("Staged binary health check failed: {e}")));
            }
        }
    };

    if !status.success() {
        return Err(Invalid(format!(
            "Staged binary health check exited with {status}"
        )));
    }

    if let Some(expected) = expected_version {
        let out = rx.recv_timeout(Duration::from_millis(200)).unwrap_or_default();
        if !output_matches_version(&out, expected) {
            return Err(Invalid(format!(
                "Staged binary reported unexpected version `{}` (expected {expected})",
                out.trim()
            )));
        }
    }

    Ok(())
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct State {
    enabled: bool,
    last_check: i64,
    staged: Option<String>,
    previous: Option<String>,
}

struct Install {
    exe: PathBuf,
    dir: PathBuf,
    managed: bool,
}

fn valid(v: &str) -> bool {
    parse_version(v).is_some() && v.bytes().all(|c| c.is_ascii_digit() || c == b'.')
}

fn dir_name_eq(path: &Path, expected: &str) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|name| {
            if cfg!(windows) {
                name.eq_ignore_ascii_case(expected)
            } else {
                name == expected
            }
        })
}

fn detect_managed_root(exe: &Path) -> Option<PathBuf> {
    let parent = exe.parent()?;
    if !parent.join(".osminiai-version").exists() {
        return None;
    }
    if dir_name_eq(parent, "current") {
        return parent.parent().map(Path::to_path_buf);
    }
    let versions = parent.parent()?;
    if dir_name_eq(versions, "versions") {
        return versions.parent().map(Path::to_path_buf);
    }
    None
}

#[cfg(windows)]
fn other_process_running_in(prefix: &Path, single_exe: Option<&Path>) -> bool {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    fn norm_win(p: &Path) -> String {
        let s = p.to_string_lossy().replace('/', "\\").to_ascii_lowercase();
        s.strip_prefix(r"\\?\").unwrap_or(&s).to_string()
    }

    fn norm_pair(p: &Path) -> (String, String) {
        let raw = norm_win(p);
        let canon = dunce::canonicalize(p)
            .map(|c| norm_win(&c))
            .unwrap_or_else(|_| raw.clone());
        (raw, canon)
    }

    let self_pid = std::process::id();
    let (prefix_raw, prefix_canon) = norm_pair(prefix);
    let prefix_seps: Vec<String> = [prefix_raw, prefix_canon]
        .into_iter()
        .map(|s| if s.ends_with('\\') { s } else { format!("{s}\\") })
        .collect();
    let exe_targets = single_exe.map(norm_pair);

    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE || snap.is_null() {
            // Cannot verify safely; defer switching so we never break a running process.
            return true;
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut found = false;
        if Process32FirstW(snap, &mut entry) != 0 {
            loop {
                let pid = entry.th32ProcessID;
                if pid != 0 && pid != self_pid {
                    let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
                    if !handle.is_null() {
                        let mut buf = vec![0u16; 4096];
                        let mut len = buf.len() as u32;
                        if QueryFullProcessImageNameW(handle, 0, buf.as_mut_ptr(), &mut len) != 0 {
                            let img = PathBuf::from(OsString::from_wide(&buf[..len as usize]));
                            let (img_raw, img_canon) = norm_pair(&img);
                            if let Some((ref t_raw, ref t_canon)) = exe_targets {
                                if img_raw == *t_raw
                                    || img_raw == *t_canon
                                    || img_canon == *t_raw
                                    || img_canon == *t_canon
                                {
                                    found = true;
                                }
                            } else if prefix_seps
                                .iter()
                                .any(|p| img_raw.starts_with(p) || img_canon.starts_with(p))
                            {
                                found = true;
                            }
                        }
                        CloseHandle(handle);
                        if found {
                            break;
                        }
                    }
                }
                if Process32NextW(snap, &mut entry) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snap);
        found
    }
}

#[cfg(target_os = "linux")]
fn other_process_running_under_dir(dir: &Path) -> bool {
    let self_pid = std::process::id();
    let target = dunce::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    let Ok(entries) = fs::read_dir("/proc") else {
        return false;
    };
    for entry in entries.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|s| s.parse::<u32>().ok())
        else {
            continue;
        };
        if pid == self_pid {
            continue;
        }
        if let Ok(exe) = fs::read_link(entry.path().join("exe")) {
            if exe.starts_with(&target) {
                return true;
            }
        }
    }
    false
}

impl Install {
    fn from_exe(raw_exe: PathBuf) -> Result<Self> {
        let exe = dunce::canonicalize(&raw_exe).unwrap_or_else(|_| raw_exe.clone());
        if let Some(root) = detect_managed_root(&exe).or_else(|| detect_managed_root(&raw_exe)) {
            return Ok(Self {
                dir: root,
                exe,
                managed: true,
            });
        }
        let home = env::var_os(if cfg!(windows) {
            "LOCALAPPDATA"
        } else {
            "XDG_CONFIG_HOME"
        })
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| env::home_dir().map(|p| p.join(".config")))
        .ok_or_else(|| Invalid("Missing home directory".into()))?;
        let dir = home
            .join("osminiai/updates")
            .join(&sha256_hex(exe.as_os_str().as_encoded_bytes())[..16]);
        Ok(Self {
            exe,
            dir,
            managed: false,
        })
    }

    fn locate() -> Result<Self> {
        Self::from_exe(env::current_exe()?)
    }

    fn is_safe_to_switch(&self) -> bool {
        #[cfg(windows)]
        {
            return !other_process_running_in(
                &self.dir,
                if self.managed { None } else { Some(&self.exe) },
            );
        }
        #[cfg(target_os = "linux")]
        {
            // Switching a symlink atomically on Linux is safe for running processes,
            // because existing processes hold open mappings/paths under versions/<old>
            // (which we keep). If current fell back to a real copied directory, defer
            // while another process runs from it.
            let current = self.dir.join("current");
            if self.managed && current.exists() && !current.is_symlink() {
                return !other_process_running_under_dir(&current);
            }
            return true;
        }
        #[cfg(not(any(windows, target_os = "linux")))]
        {
            true
        }
    }

    fn state(&self) -> Result<State> {
        match fs::read(self.dir.join("update-state.json")) {
            Ok(b) => Ok(serde_json::from_slice(&b)?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(State::default()),
            Err(e) => Err(e.into()),
        }
    }

    fn save(&self, s: &State) -> Result<()> {
        fs::create_dir_all(&self.dir)?;
        let mut f = tempfile::NamedTempFile::new_in(&self.dir)?;
        f.write_all(&serde_json::to_vec_pretty(s)?)?;
        f.persist(self.dir.join("update-state.json"))
            .map_err(|e| e.error)?;
        Ok(())
    }

    fn lock(&self) -> Result<fd_lock::RwLock<fs::File>> {
        fs::create_dir_all(&self.dir)?;
        Ok(fd_lock::RwLock::new(
            fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(self.dir.join("update.lock"))?,
        ))
    }

    fn stage_bundle_from_archive(&self, archive_path: &Path, version: &str) -> Result<()> {
        let tmp = tempfile::tempdir_in(&self.dir)?;
        let out = tmp.path().join("out");
        let binary = extract_osminiai_binary(archive_path, &out)?;
        if fs::metadata(&binary)?.len() == 0 {
            return Err(Invalid("Empty update".into()));
        }
        let stage = self.dir.join("staged");
        if self.managed || cfg!(windows) {
            let bundle = binary
                .parent()
                .ok_or_else(|| Invalid("Invalid release bundle layout".into()))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&binary, fs::Permissions::from_mode(0o755))?;
            }
            fs::write(bundle.join(".osminiai-version"), version)?;
            if cfg!(windows) && stage.is_file() {
                fs::remove_file(&stage)?;
            } else if stage.exists() {
                fs::remove_dir_all(&stage)?;
            }
            fs::rename(bundle, &stage)?;
        } else {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&binary, fs::Permissions::from_mode(0o755))?;
            }
            if stage.is_dir() {
                fs::remove_dir_all(&stage)?;
            }
            fs::rename(binary, &stage)?;
        }
        Ok(())
    }

    fn staged_binary_path(&self) -> PathBuf {
        let stage = self.dir.join("staged");
        if cfg!(windows) && !self.managed {
            return stage.join("osminiai.exe");
        }
        if self.managed {
            let name = self.exe.file_name().unwrap_or_else(|| {
                std::ffi::OsStr::new(if cfg!(windows) {
                    "osminiai.exe"
                } else {
                    "osminiai"
                })
            });
            stage.join(name)
        } else {
            stage
        }
    }

    fn discard_staged(&self) {
        let stage = self.dir.join("staged");
        if stage.is_dir() {
            let _ = fs::remove_dir_all(&stage);
        } else if stage.exists() || stage.is_symlink() {
            let _ = fs::remove_file(&stage);
        }
    }

    fn rollback_after_failed_launch(
        &self,
        failed_version: &str,
        prev_before_switch: Option<String>,
        recorded_previous: Option<String>,
    ) -> Result<()> {
        let mut lock = self.lock()?;
        let _guard = lock.write()?;
        let mut state = self.state()?;
        if state.previous.is_none() {
            state.previous = recorded_previous;
        }
        self.switch(None, &mut state)?;
        state.staged = None;
        state.previous = prev_before_switch;
        self.save(&state)?;
        if self.managed && valid(failed_version) {
            let broken = self.dir.join("versions").join(failed_version);
            let current_ver = fs::read_to_string(self.dir.join("current/.osminiai-version"))
                .ok()
                .map(|s| s.trim().to_string());
            if current_ver.as_deref() != Some(failed_version) && broken.exists() {
                let _ = fs::remove_dir_all(broken);
            }
        }
        Ok(())
    }

    fn switch(&self, version: Option<&str>, state: &mut State) -> Result<(PathBuf, bool)> {
        if !self.managed {
            let mut name = self.exe.as_os_str().to_owned();
            name.push(".previous");
            let previous = PathBuf::from(name);
            let source = if version.is_some() {
                self.staged_binary_path()
            } else {
                previous.clone()
            };
            // Read rollback bytes before replacing the .previous snapshot.
            let bytes = fs::read(&source)?;
            let mut tmp = tempfile::NamedTempFile::new_in(self.exe.parent().unwrap())?;
            fs::copy(&self.exe, tmp.path())?;
            tmp.flush()?;
            tmp.persist(previous).map_err(|e| e.error)?;
            #[cfg(windows)]
            if version.is_some() {
                let deferred = replace_windows_bundle(&source, &self.exe, true)?;
                return Ok((self.exe.clone(), deferred));
            }
            let deferred = replace_for_update(&self.exe, &bytes, version.is_some())?;
            return Ok((self.exe.clone(), deferred));
        }
        let versions = self.dir.join("versions");
        let current = self.dir.join("current");
        let old = match fs::read_to_string(current.join(".osminiai-version")) {
            Ok(s) => s.trim().to_string(),
            Err(_) if version.is_none() => String::new(),
            Err(e) => return Err(e.into()),
        };
        let mut others = fs::read_dir(&versions)?
            .flatten()
            .map(|d| d.path())
            .filter(|p| p.join(".osminiai-version").exists() && *p != versions.join(&old))
            .collect::<Vec<_>>();
        // Deterministic fallback ordering by semver (and name tie-breaker), not mtime.
        others.sort_by(|a, b| {
            let va = a
                .file_name()
                .and_then(|s| s.to_str())
                .and_then(parse_version);
            let vb = b
                .file_name()
                .and_then(|s| s.to_str())
                .and_then(parse_version);
            va.cmp(&vb).then_with(|| a.file_name().cmp(&b.file_name()))
        });
        let dest = if let Some(v) = version {
            if !valid(v) || v == old {
                return Err(Invalid("Invalid staged version".into()));
            }
            let dest = versions.join(v);
            let staged = self.dir.join("staged");
            if !dest.join(".osminiai-version").exists() {
                if dest.exists() {
                    fs::remove_dir_all(&dest)?;
                }
                fs::rename(&staged, &dest)?;
            } else if staged.exists() {
                let _ = fs::remove_dir_all(&staged);
            }
            dest
        } else if let Some(prev) = state
            .previous
            .as_deref()
            .filter(|p| valid(p) && *p != old)
            .map(|p| versions.join(p))
            .filter(|p| p.join(".osminiai-version").exists())
        {
            prev
        } else {
            others
                .pop()
                .ok_or_else(|| Invalid("No previous release".into()))?
        };
        let binary = self.exe.file_name().unwrap();
        if !dest.join(binary).is_file() {
            return Err(Invalid("Missing release binary".into()));
        }
        #[cfg(windows)]
        prepare_managed_browser(&dest, &current)?;
        let work = tempfile::tempdir_in(&self.dir)?;
        let next = work.path().join("next");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&dest, &next)?;
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            if !Command::new("cmd.exe")
                .creation_flags(0x08000000)
                .args(["/d", "/c", "mklink", "/J"])
                .arg(&next)
                .arg(&dest)
                .output()?
                .status
                .success()
            {
                return Err(Invalid("Could not create update junction".into()));
            }
        }
        if current.exists() && (cfg!(windows) || !current.is_symlink()) {
            let backup = work.path().join("old");
            fs::rename(&current, &backup)?;
            if let Err(e) = fs::rename(&next, &current) {
                let _ = fs::rename(backup, &current);
                return Err(e.into());
            }
        } else {
            fs::rename(&next, &current)?;
        }
        if valid(&old) {
            state.previous = Some(old);
        }
        for p in others {
            if p != dest {
                let _ = fs::remove_dir_all(p);
            }
        }
        Ok((current.join(binary), false))
    }

    async fn stage(&self) -> Result<()> {
        let info = fetch_latest_release(&latest_release_url()).await?;
        if !valid(&info.version) || !is_newer_version(&info.version, current_version()) {
            return Ok(());
        }
        fs::create_dir_all(&self.dir)?;
        let tmp = tempfile::tempdir_in(&self.dir)?;
        let archive = download_verified_archive(&info, tmp.path(), |_, _| {}).await?;
        let mut lock = self.lock()?;
        let _guard = lock.write()?;
        let mut state = self.state()?;
        if !state.enabled {
            return Ok(());
        }
        self.stage_bundle_from_archive(&archive.archive_path, &info.version)?;
        state.staged = Some(info.version);
        self.save(&state)
    }
}

#[cfg(not(windows))]
pub(crate) fn install_managed_archive(
    target: &Path,
    archive_path: &Path,
    version: &str,
) -> Result<bool> {
    let install = Install::from_exe(target.to_path_buf())?;
    if !install.managed {
        return Ok(false);
    }
    let mut lock = install.lock()?;
    let _guard = lock.write()?;
    let mut state = install.state()?;
    install.stage_bundle_from_archive(archive_path, version)?;
    install.switch(Some(version), &mut state)?;
    state.staged = None;
    install.save(&state)?;
    Ok(true)
}

pub fn control(mode: Option<&str>, machine: bool) -> Result<()> {
    let install = Install::locate()?;
    let mut lock = install.lock()?;
    let _guard = lock.write()?;
    let mut state = install.state()?;
    match mode {
        Some("status") => {}
        Some(m) => {
            state.enabled = m == "on";
            install.save(&state)?;
        }
        None => {
            if !install.is_safe_to_switch() {
                return Err(Invalid(
                    "Another OSminiAI process is running from this install directory. Close it and retry `osminiai update --rollback`."
                        .into(),
                ));
            }
            let (_, deferred) = install.switch(None, &mut state)?;
            state.staged = None;
            install.save(&state)?;
            if machine {
                println!("{}", serde_json::json!({"ok":true}))
            } else if deferred {
                println!("File in use. OSminiAI will restore the previous release on exit.");
            } else {
                println!("Restored previous release.");
            }
            return Ok(());
        }
    }
    if machine {
        println!("{}", serde_json::json!({"ok":true,"enabled":state.enabled}));
        return Ok(());
    }
    println!(
        "Auto-update {}{}",
        if state.enabled { "on" } else { "off" },
        if env_disables_update() {
            " (disabled by OSMINIAI_NO_UPDATE)"
        } else {
            ""
        }
    );
    Ok(())
}

const WORKER: &str = "--internal-stage-update";

pub async fn startup() {
    let worker = env::args_os().len() == 2 && env::args_os().nth(1).is_some_and(|a| a == WORKER);
    if !env_disables_update()
        && (worker || !env::args_os().any(|a| a == "update" || a == "--dry-run"))
    {
        if let Ok(i) = Install::locate() {
            if i.state().is_ok_and(|s| s.enabled) {
                if worker {
                    let _ = i.stage().await;
                } else if let Err(e) = start(&i) {
                    eprintln!("Auto-update: {e}");
                }
            }
        }
    }
    if worker {
        std::process::exit(0)
    }
}

fn launch_updated(path: &Path) -> std::io::Result<Option<i32>> {
    let mut cmd = Command::new(path);
    cmd.args(env::args_os().skip(1));
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        Err(cmd.exec())
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::System::Console::GetConsoleWindow;
        if unsafe { GetConsoleWindow().is_null() } {
            cmd.creation_flags(0x08000000);
        }
        Ok(Some(cmd.status()?.code().unwrap_or(1)))
    }
}

fn apply_staged_with<F>(i: &Install, timeout: Duration, launch: F) -> Result<bool>
where
    F: FnOnce(&Path) -> std::io::Result<Option<i32>>,
{
    apply_staged_with_check(
        i,
        |bin, v| health_check_binary(bin, Some(v), timeout),
        launch,
    )
}

fn apply_staged_with_check<C, F>(i: &Install, check: C, launch: F) -> Result<bool>
where
    C: FnOnce(&Path, &str) -> Result<()>,
    F: FnOnce(&Path) -> std::io::Result<Option<i32>>,
{
    let mut lock = i.lock()?;
    let guard = lock.write()?;
    let mut state = i.state()?;
    if !state.enabled {
        return Ok(false);
    }
    if let Some(v) = state.staged.clone() {
        if is_newer_version(&v, current_version()) {
            if !i.is_safe_to_switch() {
                // Defer applying while another OSminiAI/desktop/browser process runs
                // from this install dir; keep state.staged intact for next startup.
                return Ok(true);
            }
            let staged_bin = i.staged_binary_path();
            if let Err(err) = check(&staged_bin, &v) {
                i.discard_staged();
                state.staged = None;
                i.save(&state)?;
                eprintln!(
                    "Auto-update: staged release {v} failed health check ({err}); discarded and staying on {}.",
                    current_version()
                );
                return Ok(true);
            }
            let prev_before_switch = state.previous.clone();
            let (path, deferred) = i.switch(Some(&v), &mut state)?;
            let recorded_previous = state.previous.clone();
            i.discard_staged();
            state.staged = None;
            i.save(&state)?;
            drop(guard);
            if deferred {
                eprintln!("File in use. The update helper will retry after this process exits.");
                std::process::exit(0);
            }
            match launch(&path) {
                Ok(Some(code)) => std::process::exit(code),
                Ok(None) => return Ok(true),
                Err(err) => {
                    match i.rollback_after_failed_launch(&v, prev_before_switch, recorded_previous)
                    {
                        Ok(()) => eprintln!(
                            "Auto-update: failed to launch {v} ({err}); rolled back to previous version."
                        ),
                        Err(rb_err) => eprintln!(
                            "Auto-update: failed to launch {v} ({err}); automatic rollback failed ({rb_err})."
                        ),
                    }
                    return Ok(true);
                }
            }
        }
        i.discard_staged();
        state.staged = None;
        i.save(&state)?;
    }
    Ok(false)
}

fn start(i: &Install) -> Result<()> {
    if apply_staged_with(i, HEALTH_CHECK_TIMEOUT, launch_updated)? {
        return Ok(());
    }
    let mut lock = i.lock()?;
    let _guard = lock.write()?;
    let mut state = i.state()?;
    if !state.enabled {
        return Ok(());
    }
    let now = chrono::Utc::now().timestamp();
    if now.saturating_sub(state.last_check) >= 86400 {
        state.last_check = now;
        i.save(&state)?;
        let mut cmd = Command::new(&i.exe);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000);
        }
        cmd.arg(WORKER)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_and_manual_rollback() {
        let tmp = tempfile::tempdir().unwrap();
        let i = Install {
            dir: tmp.path().into(),
            exe: tmp.path().join(if cfg!(windows) {
                "osminiai.exe"
            } else {
                "program"
            }),
            managed: false,
        };
        assert!(!i.state().unwrap().enabled);
        let mut state = State {
            enabled: true,
            last_check: 100,
            staged: Some("2.0.0".into()),
            previous: None,
        };
        i.save(&state).unwrap();
        assert_eq!(i.state().unwrap().last_check, 100);
        fs::write(&i.exe, "old").unwrap();
        if cfg!(windows) {
            fs::create_dir(i.dir.join("staged")).unwrap();
        }
        fs::write(i.staged_binary_path(), "new").unwrap();
        i.switch(Some("2.0.0"), &mut state).unwrap();
        assert_eq!(fs::read(&i.exe).unwrap(), b"new");
        // Rollback works even when auto-update is off
        state.enabled = false;
        i.save(&state).unwrap();
        i.switch(None, &mut state).unwrap();
        assert_eq!(fs::read(&i.exe).unwrap(), b"old");
    }

    fn test_bin_name() -> &'static str {
        if cfg!(windows) {
            "osminiai.exe"
        } else {
            "osminiai"
        }
    }

    fn link_dir(target: &Path, link: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).unwrap();
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            assert!(Command::new("cmd.exe")
                .creation_flags(0x08000000)
                .args(["/d", "/c", "mklink", "/J"])
                .arg(link)
                .arg(target)
                .output()
                .unwrap()
                .status
                .success());
        }
    }

    fn write_script(dir: &Path, stem: &str, unix_body: &str, win_body: &str) -> PathBuf {
        #[cfg(unix)]
        {
            let _ = win_body;
            use std::os::unix::fs::PermissionsExt;
            let path = dir.join(stem);
            fs::write(&path, unix_body).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
            path
        }
        #[cfg(windows)]
        {
            let _ = unix_body;
            let path = dir.join(format!("{stem}.cmd"));
            fs::write(&path, win_body.replace("\r\n", "\n").replace('\n', "\r\n")).unwrap();
            path
        }
    }

    fn write_version_script(path: &Path, version: &str) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::write(path, format!("#!/bin/sh\necho 'osminiai {version}'\n")).unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        #[cfg(windows)]
        {
            fs::write(path, format!("@echo off\r\necho osminiai {version}\r\n")).unwrap();
        }
    }

    fn write_broken_binary(path: &Path) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::write(path, "#!/nonexistent/osminiai-bad-interpreter\n").unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        #[cfg(windows)]
        {
            fs::write(path, b"not a valid windows executable").unwrap();
        }
    }

    #[test]
    fn managed_locate_symlink_and_copy() {
        let bin = test_bin_name();
        let tmp = tempfile::tempdir().unwrap();
        let v1 = tmp.path().join("versions").join("1.8.6");
        fs::create_dir_all(&v1).unwrap();
        fs::write(v1.join(".osminiai-version"), "1.8.6").unwrap();
        fs::write(v1.join(bin), "bin").unwrap();
        let current = tmp.path().join("current");
        link_dir(&v1, &current);

        let via_symlink = Install::from_exe(current.join(bin)).unwrap();
        assert!(via_symlink.managed);
        assert_eq!(via_symlink.dir, dunce::canonicalize(tmp.path()).unwrap());

        let via_version = Install::from_exe(v1.join(bin)).unwrap();
        assert!(via_version.managed);
        assert_eq!(via_version.dir, dunce::canonicalize(tmp.path()).unwrap());

        // Copy fallback (current is a real directory)
        let tmp2 = tempfile::tempdir().unwrap();
        let cur2 = tmp2.path().join("current");
        fs::create_dir_all(&cur2).unwrap();
        fs::write(cur2.join(".osminiai-version"), "1.8.6").unwrap();
        fs::write(cur2.join(bin), "bin").unwrap();
        let via_copy = Install::from_exe(cur2.join(bin)).unwrap();
        assert!(via_copy.managed);
        assert_eq!(via_copy.dir, dunce::canonicalize(tmp2.path()).unwrap());
    }

    #[test]
    fn managed_stage_full_bundle_switch_and_deterministic_rollback_when_auto_off() {
        let bin = test_bin_name();
        let tmp = tempfile::tempdir().unwrap();
        let v1 = tmp.path().join("versions").join("1.0.0");
        let v_older = tmp.path().join("versions").join("0.9.0");
        for (path, v) in [(&v1, "1.0.0"), (&v_older, "0.9.0")] {
            fs::create_dir_all(path).unwrap();
            fs::write(path.join(".osminiai-version"), v).unwrap();
            fs::write(path.join(bin), v).unwrap();
        }
        let current = tmp.path().join("current");
        link_dir(&v1, &current);

        // Build a full release bundle with osminibrowser/, skills/, vrooom/
        #[cfg(unix)]
        let archive = {
            use std::io::Cursor;
            let archive = tmp.path().join("osminiai-v2.0.0-linux-x86_64.tar.gz");
            let file = fs::File::create(&archive).unwrap();
            let enc = flate2::write::GzEncoder::new(file, flate2::Compression::default());
            let mut tar = tar::Builder::new(enc);
            let top = "osminiai-v2.0.0-linux-x86_64";
            for (rel, data, mode) in [
                ("osminiai", b"2.0.0-bin".as_slice(), 0o755),
                (
                    "osminibrowser/headless_shell",
                    b"browser-bin".as_slice(),
                    0o755,
                ),
                ("osminibrowser/libdemo.so.1", b"so-bytes".as_slice(), 0o644),
                ("skills/page-snapshot.json", b"{}".as_slice(), 0o644),
                ("vrooom/libvulkan_vrooom.so", b"vk-bytes".as_slice(), 0o755),
            ] {
                let mut h = tar::Header::new_gnu();
                h.set_size(data.len() as u64);
                h.set_mode(mode);
                h.set_cksum();
                tar.append_data(&mut h, format!("{top}/{rel}"), Cursor::new(data))
                    .unwrap();
            }
            let mut sym = tar::Header::new_gnu();
            sym.set_entry_type(tar::EntryType::Symlink);
            sym.set_size(0);
            sym.set_mode(0o777);
            sym.set_cksum();
            tar.append_link(
                &mut sym,
                format!("{top}/osminibrowser/libdemo.so"),
                "libdemo.so.1",
            )
            .unwrap();
            tar.finish().unwrap();
            archive
        };
        #[cfg(windows)]
        let (archive, win_browser_pe) = {
            let mut pe = [0u8; 158];
            pe[..2].copy_from_slice(b"MZ");
            pe[60] = 64;
            pe[64..66].copy_from_slice(b"PE");
            pe[156] = 3; // IMAGE_SUBSYSTEM_WINDOWS_CUI
            let archive = tmp.path().join("osminiai-v2.0.0-win64.zip");
            let file = fs::File::create(&archive).unwrap();
            let mut zip = zip::ZipWriter::new(file);
            let options = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated);
            let top = "osminiai-v2.0.0-win64";
            for (rel, data) in [
                ("osminiai.exe", b"2.0.0-bin".as_slice()),
                ("osminibrowser/headless_shell.exe", pe.as_slice()),
                ("skills/page-snapshot.json", b"{}".as_slice()),
                ("vrooom/vulkan_vrooom.dll", b"vk-bytes".as_slice()),
            ] {
                zip.start_file(format!("{top}/{rel}"), options).unwrap();
                zip.write_all(data).unwrap();
            }
            zip.finish().unwrap();
            (archive, pe)
        };

        let i = Install {
            dir: tmp.path().into(),
            exe: v1.join(bin),
            managed: true,
        };
        i.stage_bundle_from_archive(&archive, "2.0.0").unwrap();
        let mut state = State {
            enabled: true,
            last_check: 0,
            staged: Some("2.0.0".into()),
            previous: None,
        };
        i.switch(Some("2.0.0"), &mut state).unwrap();
        state.staged = None;
        assert_eq!(state.previous.as_deref(), Some("1.0.0"));
        assert_eq!(fs::read(current.join(bin)).unwrap(), b"2.0.0-bin");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::read(current.join("osminibrowser").join("headless_shell")).unwrap(),
                b"browser-bin"
            );
            assert_eq!(
                fs::metadata(current.join("osminibrowser").join("headless_shell"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o111,
                0o111
            );
            assert!(current
                .join("osminibrowser")
                .join("libdemo.so")
                .symlink_metadata()
                .unwrap()
                .file_type()
                .is_symlink());
            assert_eq!(
                fs::read(current.join("osminibrowser").join("libdemo.so")).unwrap(),
                b"so-bytes"
            );
            assert!(current
                .join("vrooom")
                .join("libvulkan_vrooom.so")
                .is_file());
        }
        #[cfg(windows)]
        {
            assert_eq!(
                fs::read(current.join("osminibrowser").join("headless_shell.exe")).unwrap(),
                win_browser_pe.as_slice()
            );
            assert!(current.join("vrooom").join("vulkan_vrooom.dll").is_file());
        }
        assert!(current
            .join("skills")
            .join("page-snapshot.json")
            .is_file());
        // Older 0.9.0 was pruned while 1.0.0 (previous) was kept
        assert!(!v_older.exists());
        assert!(v1.exists());

        // Turn auto-update off and add a decoy newer-mtime version 1.5.0; rollback MUST
        // deterministically pick state.previous ("1.0.0"), NOT mtime!
        state.enabled = false;
        let decoy = tmp.path().join("versions").join("1.5.0");
        fs::create_dir_all(&decoy).unwrap();
        fs::write(decoy.join(".osminiai-version"), "1.5.0").unwrap();
        fs::write(decoy.join(bin), "1.5.0").unwrap();
        i.save(&state).unwrap();

        let mut loaded = i.state().unwrap();
        assert!(!loaded.enabled);
        i.switch(None, &mut loaded).unwrap();
        assert_eq!(current.canonicalize().unwrap(), v1.canonicalize().unwrap());
        assert_eq!(loaded.previous.as_deref(), Some("2.0.0"));
    }

    #[test]
    fn health_check_validates_good_broken_and_non_executable_binaries() {
        let tmp = tempfile::tempdir().unwrap();
        let good = write_script(
            tmp.path(),
            "good",
            "#!/bin/sh\necho 'osminiai 99.0.0'\n",
            "@echo off\necho osminiai 99.0.0\n",
        );
        health_check_binary(&good, Some("99.0.0"), Duration::from_secs(5)).unwrap();
        assert!(health_check_binary(&good, Some("98.0.0"), Duration::from_secs(5)).is_err());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let non_exec = tmp.path().join("non_exec");
            fs::write(&non_exec, "#!/bin/sh\necho 'osminiai 99.0.0'\n").unwrap();
            fs::set_permissions(&non_exec, fs::Permissions::from_mode(0o644)).unwrap();
            assert!(
                health_check_binary(&non_exec, Some("99.0.0"), Duration::from_secs(5)).is_err()
            );
        }

        let broken = tmp.path().join(if cfg!(windows) {
            "bad_bin.exe"
        } else {
            "bad_interp"
        });
        write_broken_binary(&broken);
        assert!(health_check_binary(&broken, Some("99.0.0"), Duration::from_secs(5)).is_err());

        let nonzero = write_script(
            tmp.path(),
            "nonzero",
            "#!/bin/sh\nexit 1\n",
            "@echo off\nexit /b 1\n",
        );
        assert!(health_check_binary(&nonzero, Some("99.0.0"), Duration::from_secs(5)).is_err());

        let missing = tmp.path().join(if cfg!(windows) {
            "missing.exe"
        } else {
            "missing"
        });
        assert!(health_check_binary(&missing, Some("99.0.0"), Duration::from_secs(5)).is_err());

        let slow = write_script(
            tmp.path(),
            "slow",
            "#!/bin/sh\nsleep 5\necho 'osminiai 99.0.0'\n",
            "@echo off\nping -n 6 127.0.0.1 >nul\necho osminiai 99.0.0\n",
        );
        assert!(health_check_binary(&slow, Some("99.0.0"), Duration::from_millis(150)).is_err());
    }

    #[test]
    fn broken_staged_update_is_discarded_without_switching() {
        let bin = test_bin_name();

        // Managed install with broken staged binary (bad interpreter on Unix / invalid PE on Windows)
        let tmp = tempfile::tempdir().unwrap();
        let v1 = tmp.path().join("versions").join("1.0.0");
        let staged = tmp.path().join("staged");
        fs::create_dir_all(&v1).unwrap();
        fs::create_dir_all(&staged).unwrap();
        fs::write(v1.join(".osminiai-version"), "1.0.0").unwrap();
        fs::write(v1.join(bin), b"old-managed-binary").unwrap();
        let current = tmp.path().join("current");
        link_dir(&v1, &current);

        fs::write(staged.join(".osminiai-version"), "99.0.0").unwrap();
        write_broken_binary(&staged.join(bin));

        let i = Install {
            dir: tmp.path().into(),
            exe: v1.join(bin),
            managed: true,
        };
        let state = State {
            enabled: true,
            last_check: chrono::Utc::now().timestamp(),
            staged: Some("99.0.0".into()),
            previous: None,
        };
        i.save(&state).unwrap();

        let mut launched = false;
        let handled = apply_staged_with(&i, Duration::from_secs(5), |_| {
            launched = true;
            Ok(None)
        })
        .unwrap();
        assert!(handled);
        assert!(!launched);
        assert_eq!(current.canonicalize().unwrap(), v1.canonicalize().unwrap());
        assert!(!staged.exists());
        assert!(i.state().unwrap().staged.is_none());

        // Unmanaged install with broken staged file
        let tmp_u = tempfile::tempdir().unwrap();
        let exe_u = tmp_u.path().join(bin);
        fs::write(&exe_u, b"old-binary").unwrap();
        let iu = Install {
            dir: tmp_u.path().into(),
            exe: exe_u.clone(),
            managed: false,
        };
        let staged_u = tmp_u.path().join("staged");
        if cfg!(windows) {
            fs::create_dir(&staged_u).unwrap();
        }
        write_broken_binary(&iu.staged_binary_path());
        iu.save(&State {
            enabled: true,
            last_check: chrono::Utc::now().timestamp(),
            staged: Some("99.0.0".into()),
            previous: None,
        })
        .unwrap();
        let handled_u = apply_staged_with(&iu, Duration::from_secs(5), |_| Ok(None)).unwrap();
        assert!(handled_u);
        assert_eq!(fs::read(&exe_u).unwrap(), b"old-binary");
        assert!(!staged_u.exists());
        assert!(iu.state().unwrap().staged.is_none());
    }

    #[test]
    fn failed_launch_after_switch_automatically_rolls_back() {
        // Managed install: health check passes, simulated exec fails -> rolled back to 1.0.0
        let script_name = if cfg!(windows) {
            "osminiai.cmd"
        } else {
            "osminiai"
        };
        let tmp = tempfile::tempdir().unwrap();
        let v1 = tmp.path().join("versions").join("1.0.0");
        let staged = tmp.path().join("staged");
        fs::create_dir_all(&v1).unwrap();
        fs::create_dir_all(&staged).unwrap();
        fs::write(v1.join(".osminiai-version"), "1.0.0").unwrap();
        write_version_script(&v1.join(script_name), "1.0.0");
        let current = tmp.path().join("current");
        link_dir(&v1, &current);

        fs::write(staged.join(".osminiai-version"), "99.0.0").unwrap();
        write_version_script(&staged.join(script_name), "99.0.0");

        let i = Install {
            dir: tmp.path().into(),
            exe: v1.join(script_name),
            managed: true,
        };
        i.save(&State {
            enabled: true,
            last_check: chrono::Utc::now().timestamp(),
            staged: Some("99.0.0".into()),
            previous: None,
        })
        .unwrap();

        let handled = apply_staged_with(&i, Duration::from_secs(5), |launched_path| {
            // Confirm switch actually happened before launch failed
            assert_eq!(
                launched_path.canonicalize().unwrap(),
                tmp.path()
                    .join("versions")
                    .join("99.0.0")
                    .join(script_name)
                    .canonicalize()
                    .unwrap()
            );
            Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "simulated exec failure",
            ))
        })
        .unwrap();
        assert!(handled);
        assert_eq!(current.canonicalize().unwrap(), v1.canonicalize().unwrap());
        assert!(!tmp.path().join("versions").join("99.0.0").exists());
        assert!(i.state().unwrap().staged.is_none());

        // Unmanaged install: health check passes, simulated exec fails -> exe restored to old bytes
        let bin = test_bin_name();
        let tmp_u = tempfile::tempdir().unwrap();
        let exe_u = tmp_u.path().join(bin);
        let iu = Install {
            dir: tmp_u.path().into(),
            exe: exe_u.clone(),
            managed: false,
        };
        let staged_u = tmp_u.path().join("staged");
        #[cfg(unix)]
        let (old_bytes, new_bytes) = {
            write_version_script(&exe_u, "1.0.0");
            write_version_script(&iu.staged_binary_path(), "99.0.0");
            (
                fs::read(&exe_u).unwrap(),
                fs::read(iu.staged_binary_path()).unwrap(),
            )
        };
        #[cfg(windows)]
        let (old_bytes, new_bytes) = {
            let old = b"old-unmanaged-1.0.0".to_vec();
            let new = b"new-unmanaged-99.0.0".to_vec();
            fs::write(&exe_u, &old).unwrap();
            fs::create_dir(&staged_u).unwrap();
            fs::write(iu.staged_binary_path(), &new).unwrap();
            (old, new)
        };
        iu.save(&State {
            enabled: true,
            last_check: chrono::Utc::now().timestamp(),
            staged: Some("99.0.0".into()),
            previous: None,
        })
        .unwrap();
        let expected_new = new_bytes.clone();
        #[cfg(unix)]
        let handled_u = apply_staged_with(&iu, Duration::from_secs(5), |launched_path| {
            assert_eq!(fs::read(launched_path).unwrap(), expected_new);
            Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "simulated exec failure",
            ))
        })
        .unwrap();
        #[cfg(windows)]
        let handled_u = {
            let expected_staged = iu.staged_binary_path();
            apply_staged_with_check(
                &iu,
                |bin, v| {
                    assert_eq!(bin, expected_staged);
                    assert_eq!(v, "99.0.0");
                    Ok(())
                },
                |launched_path| {
                    assert_eq!(fs::read(launched_path).unwrap(), expected_new);
                    Err(std::io::Error::new(
                        std::io::ErrorKind::PermissionDenied,
                        "simulated exec failure",
                    ))
                },
            )
            .unwrap()
        };
        assert!(handled_u);
        assert_eq!(fs::read(&exe_u).unwrap(), old_bytes);
        assert!(!staged_u.exists());
        assert!(iu.state().unwrap().staged.is_none());
    }
}
