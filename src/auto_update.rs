//! Opt-in startup updates. Only the worker downloads. Only a foreground
//! startup consumes a completed stage, before parsing the user's command.
use crate::{updater::*, OsMiniError::Invalid, Result};
use serde::{Deserialize, Serialize};
use std::{
    env, fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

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
        if self.managed {
            let bundle = binary
                .parent()
                .ok_or_else(|| Invalid("Invalid release bundle layout".into()))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&binary, fs::Permissions::from_mode(0o755))?;
            }
            fs::write(bundle.join(".osminiai-version"), version)?;
            if stage.exists() {
                fs::remove_dir_all(&stage)?;
            }
            fs::rename(bundle, &stage)?;
        } else {
            if stage.is_dir() {
                fs::remove_dir_all(&stage)?;
            }
            fs::rename(binary, &stage)?;
        }
        Ok(())
    }

    fn switch(&self, version: Option<&str>, state: &mut State) -> Result<PathBuf> {
        if !self.managed {
            let mut name = self.exe.as_os_str().to_owned();
            name.push(".previous");
            let previous = PathBuf::from(name);
            let bytes = fs::read(if version.is_some() {
                self.dir.join("staged")
            } else {
                previous.clone()
            })?;
            let mut tmp = tempfile::NamedTempFile::new_in(self.exe.parent().unwrap())?;
            fs::copy(&self.exe, tmp.path())?;
            tmp.flush()?;
            tmp.persist(previous).map_err(|e| e.error)?;
            replace_binary(&self.exe, &bytes)?;
            return Ok(self.exe.clone());
        }
        let versions = self.dir.join("versions");
        let current = self.dir.join("current");
        let old = fs::read_to_string(current.join(".osminiai-version"))?;
        let old = old.trim().to_string();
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
        if cfg!(windows) || !current.is_symlink() {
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
        Ok(current.join(binary))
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

pub fn control(mode: Option<&str>) -> Result<()> {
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
            install.switch(None, &mut state)?;
            state.staged = None;
            install.save(&state)?;
            println!("Restored previous release.");
            return Ok(());
        }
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

fn start(i: &Install) -> Result<()> {
    let mut lock = i.lock()?;
    let guard = lock.write()?;
    let mut state = i.state()?;
    if !state.enabled {
        return Ok(());
    }
    if let Some(v) = state.staged.clone() {
        if is_newer_version(&v, current_version()) {
            if !i.is_safe_to_switch() {
                // Defer applying while another OSminiAI/desktop/browser process runs
                // from this install dir; keep state.staged intact for next startup.
                return Ok(());
            }
            let path = i.switch(Some(&v), &mut state)?;
            state.staged = None;
            i.save(&state)?;
            drop(guard);
            let mut cmd = Command::new(path);
            cmd.args(env::args_os().skip(1));
            #[cfg(unix)]
            {
                use std::os::unix::process::CommandExt;
                return Err(cmd.exec().into());
            }
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                use windows_sys::Win32::System::Console::GetConsoleWindow;
                if unsafe { GetConsoleWindow().is_null() } {
                    cmd.creation_flags(0x08000000);
                }
                std::process::exit(cmd.status()?.code().unwrap_or(1))
            }
        }
        state.staged = None;
        i.save(&state)?;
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
            exe: tmp.path().join("program"),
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
        fs::write(i.dir.join("staged"), "new").unwrap();
        i.switch(Some("2.0.0"), &mut state).unwrap();
        assert_eq!(fs::read(&i.exe).unwrap(), b"new");
        // Rollback works even when auto-update is off
        state.enabled = false;
        i.save(&state).unwrap();
        i.switch(None, &mut state).unwrap();
        assert_eq!(fs::read(&i.exe).unwrap(), b"old");
    }

    #[cfg(unix)]
    #[test]
    fn managed_locate_symlink_and_copy() {
        let tmp = tempfile::tempdir().unwrap();
        let v1 = tmp.path().join("versions/1.8.6");
        fs::create_dir_all(&v1).unwrap();
        fs::write(v1.join(".osminiai-version"), "1.8.6").unwrap();
        fs::write(v1.join("osminiai"), "bin").unwrap();
        let current = tmp.path().join("current");
        std::os::unix::fs::symlink(&v1, &current).unwrap();

        let via_symlink = Install::from_exe(current.join("osminiai")).unwrap();
        assert!(via_symlink.managed);
        assert_eq!(via_symlink.dir, dunce::canonicalize(tmp.path()).unwrap());

        let via_version = Install::from_exe(v1.join("osminiai")).unwrap();
        assert!(via_version.managed);
        assert_eq!(via_version.dir, dunce::canonicalize(tmp.path()).unwrap());

        // Copy fallback (current is a real directory)
        let tmp2 = tempfile::tempdir().unwrap();
        let cur2 = tmp2.path().join("current");
        fs::create_dir_all(&cur2).unwrap();
        fs::write(cur2.join(".osminiai-version"), "1.8.6").unwrap();
        fs::write(cur2.join("osminiai"), "bin").unwrap();
        let via_copy = Install::from_exe(cur2.join("osminiai")).unwrap();
        assert!(via_copy.managed);
        assert_eq!(via_copy.dir, dunce::canonicalize(tmp2.path()).unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn managed_stage_full_bundle_switch_and_deterministic_rollback_when_auto_off() {
        use std::io::Cursor;
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let v1 = tmp.path().join("versions/1.0.0");
        let v_older = tmp.path().join("versions/0.9.0");
        for (path, v) in [(&v1, "1.0.0"), (&v_older, "0.9.0")] {
            fs::create_dir_all(path).unwrap();
            fs::write(path.join(".osminiai-version"), v).unwrap();
            fs::write(path.join("osminiai"), v).unwrap();
        }
        let current = tmp.path().join("current");
        std::os::unix::fs::symlink(&v1, &current).unwrap();

        // Build a full release tarball with osminibrowser/, symlink, skills/, vrooom/
        let archive = tmp.path().join("osminiai-v2.0.0-linux-x86_64.tar.gz");
        {
            let file = fs::File::create(&archive).unwrap();
            let enc = flate2::write::GzEncoder::new(file, flate2::Compression::default());
            let mut tar = tar::Builder::new(enc);
            let top = "osminiai-v2.0.0-linux-x86_64";
            for (rel, data, mode) in [
                ("osminiai", b"2.0.0-bin".as_slice(), 0o755),
                ("osminibrowser/headless_shell", b"browser-bin".as_slice(), 0o755),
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
        }

        let i = Install {
            dir: tmp.path().into(),
            exe: v1.join("osminiai"),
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
        assert_eq!(fs::read(current.join("osminiai")).unwrap(), b"2.0.0-bin");
        assert_eq!(
            fs::read(current.join("osminibrowser/headless_shell")).unwrap(),
            b"browser-bin"
        );
        assert_eq!(
            fs::metadata(current.join("osminibrowser/headless_shell"))
                .unwrap()
                .permissions()
                .mode()
                & 0o111,
            0o111
        );
        assert!(current
            .join("osminibrowser/libdemo.so")
            .symlink_metadata()
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(
            fs::read(current.join("osminibrowser/libdemo.so")).unwrap(),
            b"so-bytes"
        );
        assert!(current.join("skills/page-snapshot.json").is_file());
        assert!(current.join("vrooom/libvulkan_vrooom.so").is_file());
        // Older 0.9.0 was pruned while 1.0.0 (previous) was kept
        assert!(!v_older.exists());
        assert!(v1.exists());

        // Turn auto-update off and add a decoy newer-mtime version 1.5.0; rollback MUST
        // deterministically pick state.previous ("1.0.0"), NOT mtime!
        state.enabled = false;
        let decoy = tmp.path().join("versions/1.5.0");
        fs::create_dir_all(&decoy).unwrap();
        fs::write(decoy.join(".osminiai-version"), "1.5.0").unwrap();
        fs::write(decoy.join("osminiai"), "1.5.0").unwrap();
        i.save(&state).unwrap();

        let mut loaded = i.state().unwrap();
        assert!(!loaded.enabled);
        i.switch(None, &mut loaded).unwrap();
        assert_eq!(current.canonicalize().unwrap(), v1.canonicalize().unwrap());
        assert_eq!(loaded.previous.as_deref(), Some("2.0.0"));
    }
}
