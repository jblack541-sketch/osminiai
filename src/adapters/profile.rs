use crate::adapters::browser::BrowserLaunchOpts;
use crate::error::{OsMiniError, Result};
use parking_lot::Mutex;
use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub const PROFILE_LOCK_NAME: &str = "profile.lock";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProfileKind {
    Persistent,
    Temporary,
    Fresh,
}

impl ProfileKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Persistent => "persistent",
            Self::Temporary => "temporary",
            Self::Fresh => "fresh",
        }
    }
}

pub struct ProfileLease {
    pub dir: PathBuf,
    pub mode: String,
    pub kind: ProfileKind,
    lock: Option<ProfileLock>,
    cleanup_dir: Option<PathBuf>,
}

struct ProfileLock {
    file: File,
    path: PathBuf,
    key: PathBuf,
}

fn held_profiles() -> &'static Mutex<HashSet<PathBuf>> {
    static HELD: OnceLock<Mutex<HashSet<PathBuf>>> = OnceLock::new();
    HELD.get_or_init(|| Mutex::new(HashSet::new()))
}

impl ProfileLease {
    pub fn profile_mode_label(&self) -> String {
        format!("{}-{}", self.kind.as_str(), self.mode)
    }
}

impl Drop for ProfileLease {
    fn drop(&mut self) {
        self.lock.take();
        if let Some(dir) = self.cleanup_dir.take() {
            let _ = fs::remove_dir_all(dir);
        }
    }
}

impl Drop for ProfileLock {
    fn drop(&mut self) {
        let _ = unlock_file(&self.file);
        let _ = fs::remove_file(&self.path);
        held_profiles().lock().remove(&self.key);
    }
}

pub fn profile_mode_key(opts: &BrowserLaunchOpts) -> &'static str {
    if opts.gpu {
        "gpu"
    } else if opts.ai_fast {
        "ai-fast"
    } else {
        "software"
    }
}

pub fn persistent_profile_dir(home: &Path, mode: &str) -> PathBuf {
    home.join("browser-profiles").join(mode)
}

pub fn acquire_profile(home: &Path, opts: &BrowserLaunchOpts) -> Result<ProfileLease> {
    let mode = profile_mode_key(opts).to_string();
    if opts.fresh_profile {
        return allocate_temp_profile(mode, ProfileKind::Fresh);
    }
    let persistent = persistent_profile_dir(home, &mode);
    fs::create_dir_all(&persistent)?;
    match try_lock_profile(&persistent) {
        Ok(lock) => {
            clear_stale_chrome_locks(&persistent);
            Ok(ProfileLease {
                dir: persistent,
                mode,
                kind: ProfileKind::Persistent,
                lock: Some(lock),
                cleanup_dir: None,
            })
        }
        Err(_) => allocate_temp_profile(mode, ProfileKind::Temporary),
    }
}

fn allocate_temp_profile(mode: String, kind: ProfileKind) -> Result<ProfileLease> {
    let id = uuid::Uuid::new_v4().simple().to_string();
    let root = std::env::temp_dir().join(format!("omip{}", &id[..10]));
    let dir = root.join("p");
    fs::create_dir_all(&dir)?;
    Ok(ProfileLease {
        dir,
        mode,
        kind,
        lock: None,
        cleanup_dir: Some(root),
    })
}

fn try_lock_profile(profile_dir: &Path) -> Result<ProfileLock> {
    let key = profile_dir
        .canonicalize()
        .unwrap_or_else(|_| profile_dir.to_path_buf());
    {
        let mut held = held_profiles().lock();
        if held.contains(&key) {
            return Err(OsMiniError::Other("browser profile is busy".into()));
        }
        held.insert(key.clone());
    }
    match try_lock_profile_os(profile_dir, key.clone()) {
        Ok(lock) => Ok(lock),
        Err(err) => {
            held_profiles().lock().remove(&key);
            Err(err)
        }
    }
}

fn try_lock_profile_os(profile_dir: &Path, key: PathBuf) -> Result<ProfileLock> {
    let path = profile_dir.join(PROFILE_LOCK_NAME);
    if path.exists() {
        if let Some(pid) = read_lock_pid(&path) {
            if pid != 0 && !pid_is_alive(pid) {
                let _ = fs::remove_file(&path);
            }
        }
    }
    let mut file = match open_lock_file(&path) {
        Ok(file) => file,
        Err(_) => {
            return Err(OsMiniError::Other("browser profile is busy".into()));
        }
    };
    if !try_lock_file(&file)? {
        return Err(OsMiniError::Other("browser profile is busy".into()));
    }
    file.set_len(0)?;
    file.seek(SeekFrom::Start(0))?;
    write!(file, "{}", std::process::id())?;
    file.flush()?;
    Ok(ProfileLock { file, path, key })
}

fn read_lock_pid(path: &Path) -> Option<u32> {
    let mut text = String::new();
    File::open(path).ok()?.read_to_string(&mut text).ok()?;
    text.trim().parse().ok()
}

pub(crate) fn open_lock_file(path: &Path) -> Result<File> {
    let mut opts = OpenOptions::new();
    opts.read(true).write(true).create(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // Exclusive share mode so a second process cannot open the lock file.
        opts.share_mode(0);
    }
    opts.open(path)
        .map_err(|err| OsMiniError::Other(format!("could not open profile lock: {err}")))
}

pub(crate) fn try_lock_file(file: &File) -> Result<bool> {
    #[cfg(unix)]
    {
        use std::os::unix::io::AsRawFd;
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc == 0 {
            return Ok(true);
        }
        let err = std::io::Error::last_os_error();
        if err.kind() == std::io::ErrorKind::WouldBlock
            || err.raw_os_error() == Some(libc::EWOULDBLOCK)
            || err.raw_os_error() == Some(libc::EAGAIN)
        {
            return Ok(false);
        }
        Err(err.into())
    }
    #[cfg(windows)]
    {
        // Exclusive share_mode(0) already failed the open if another process holds it.
        let _ = file;
        Ok(true)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = file;
        Ok(true)
    }
}

fn unlock_file(file: &File) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::io::AsRawFd;
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_UN) };
        if rc != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
    }
    #[cfg(not(unix))]
    {
        let _ = file;
    }
    Ok(())
}

pub(crate) fn pid_is_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    #[cfg(unix)]
    {
        let rc = unsafe { libc::kill(pid as i32, 0) };
        if rc == 0 {
            return true;
        }
        std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
        use windows_sys::Win32::System::Threading::{
            GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        };
        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if handle.is_null() {
                return false;
            }
            let mut code = 0u32;
            let ok = GetExitCodeProcess(handle, &mut code);
            CloseHandle(handle);
            ok != 0 && code == STILL_ACTIVE as u32
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = pid;
        true
    }
}

pub fn clear_stale_chrome_locks(profile_dir: &Path) {
    for name in [
        "SingletonLock",
        "SingletonSocket",
        "SingletonCookie",
        "DevToolsActivePort",
    ] {
        let path = profile_dir.join(name);
        if path.exists() {
            let _ = fs::remove_file(&path);
        }
    }
}

pub fn is_headless_shell_binary(binary: &Path) -> bool {
    binary
        .file_name()
        .and_then(|name| name.to_str())
        .map(|name| {
            let lower = name.to_ascii_lowercase();
            lower.contains("headless-shell") || lower.contains("headless_shell")
        })
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapters::browser::BrowserLaunchOpts;
    use tempfile::tempdir;

    #[test]
    fn persistent_profile_directory_is_keyed_by_renderer_mode() {
        let home = Path::new("/tmp/osminiai-home");
        assert_eq!(
            persistent_profile_dir(home, "gpu"),
            home.join("browser-profiles").join("gpu")
        );
        assert_eq!(profile_mode_key(&BrowserLaunchOpts::default()), "software");
        let gpu = BrowserLaunchOpts {
            gpu: true,
            ..BrowserLaunchOpts::default()
        };
        assert_eq!(profile_mode_key(&gpu), "gpu");
        let fast = BrowserLaunchOpts {
            ai_fast: true,
            ..BrowserLaunchOpts::default()
        };
        assert_eq!(profile_mode_key(&fast), "ai-fast");
    }

    #[test]
    fn acquire_reuses_persistent_profile_and_keeps_shader_cache() {
        let home = tempdir().unwrap();
        let opts = BrowserLaunchOpts::default();
        let first = acquire_profile(home.path(), &opts).unwrap();
        assert_eq!(first.kind, ProfileKind::Persistent);
        assert_eq!(first.dir, persistent_profile_dir(home.path(), "software"));
        let shader = first.dir.join("ShaderCache");
        fs::create_dir_all(&shader).unwrap();
        fs::write(shader.join("cache.bin"), b"keep-shader").unwrap();
        let persistent_dir = first.dir.clone();
        drop(first);
        assert!(persistent_dir.exists());
        assert_eq!(
            fs::read(persistent_dir.join("ShaderCache").join("cache.bin")).unwrap(),
            b"keep-shader"
        );
        let second = acquire_profile(home.path(), &opts).unwrap();
        assert_eq!(second.kind, ProfileKind::Persistent);
        assert_eq!(second.dir, persistent_dir);
        assert!(second.dir.join("ShaderCache").join("cache.bin").exists());
    }

    #[test]
    fn lock_contention_falls_back_to_temporary_profile() {
        let home = tempdir().unwrap();
        let opts = BrowserLaunchOpts::default();
        let first = acquire_profile(home.path(), &opts).unwrap();
        assert_eq!(first.kind, ProfileKind::Persistent);
        let second = acquire_profile(home.path(), &opts).unwrap();
        assert_eq!(second.kind, ProfileKind::Temporary);
        assert_ne!(second.dir, first.dir);
        assert!(second.dir.exists());
        let temp_dir = second.dir.clone();
        drop(second);
        assert!(!temp_dir.exists());
        assert!(first.dir.exists());
    }

    #[test]
    fn fresh_profile_always_uses_a_temporary_directory() {
        let home = tempdir().unwrap();
        let opts = BrowserLaunchOpts {
            fresh_profile: true,
            ..BrowserLaunchOpts::default()
        };
        let lease = acquire_profile(home.path(), &opts).unwrap();
        assert_eq!(lease.kind, ProfileKind::Fresh);
        assert!(!lease.dir.starts_with(home.path().join("browser-profiles")));
        let persistent = persistent_profile_dir(home.path(), "software");
        assert!(!persistent.exists() || persistent.read_dir().unwrap().next().is_none());
        let temp_dir = lease.dir.clone();
        drop(lease);
        assert!(!temp_dir.exists());
    }

    #[test]
    fn detects_headless_shell_binary_names() {
        assert!(is_headless_shell_binary(Path::new(
            "/opt/chrome-headless-shell"
        )));
        assert!(is_headless_shell_binary(Path::new(
            r"C:\playwright\chrome-headless-shell.exe"
        )));
        assert!(is_headless_shell_binary(Path::new(
            "/opt/osminiai/osminibrowser/headless_shell"
        )));
        assert!(is_headless_shell_binary(Path::new(
            r"C:\AI\osminiai\osminibrowser\headless_shell.exe"
        )));
        assert!(!is_headless_shell_binary(Path::new(
            "/usr/bin/google-chrome"
        )));
    }
}

pub(crate) fn login_profile(home: &Path, session: &str) -> Result<ProfileLease> {
    let root = super::login::directory(home, session)?;
    crate::host::checked(&root, Path::new(PROFILE_LOCK_NAME))?;
    let lock = try_lock_profile(&root)?;
    let dir = crate::host::checked(&root, Path::new("data"))?;
    super::login::private(&dir)?;
    clear_stale_chrome_locks(&dir);
    Ok(ProfileLease {
        dir, mode: "login".into(), kind: ProfileKind::Persistent,
        lock: Some(lock), cleanup_dir: None,
    })
}

pub(crate) fn forget(home: &Path, session: &str) -> Result<()> {
    let lease = login_profile(home, session)?;
    fs::remove_dir_all(&lease.dir)?;
    Ok(())
}

#[cfg(test)]
#[test]
fn login_is_private_exclusive_and_forgettable() {
    let h = tempfile::tempdir().unwrap();
    let h = h.path();
    let lease = login_profile(h, "one").unwrap();
    assert_ne!(lease.dir, login_profile(h, "two").unwrap().dir);
    assert_ne!(lease.dir, acquire_profile(h, &Default::default()).unwrap().dir);
    assert!(forget(h, "one").is_err());
    #[cfg(unix)] {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(lease.dir.metadata().unwrap().permissions().mode() & 0o777, 0o700);
    }
    let marker = lease.dir.join("cookie");
    fs::write(&marker, "test").unwrap();
    drop(lease);
    assert!(login_profile(h, "one").unwrap().dir.join("cookie").exists());
    forget(h, "one").unwrap();
    assert!(!marker.exists());
}

#[cfg(test)]
#[test]
fn login_launch_keeps_canonical_lease_and_uses_compatible_args() {
    use super::browser::{browser_base_args, interactive_args};
    let home = tempfile::tempdir().unwrap();
    let lease = login_profile(home.path(), "test").unwrap();
    assert_eq!(lease.dir, lease.dir.canonicalize().unwrap());
    let expected = format!("--user-data-dir={}", lease.dir.display());
    #[cfg(windows)]
    let expected = expected.replacen(r"\\?\", "", 1);
    for args in [
        browser_base_args(&lease.dir),
        interactive_args(&lease.dir, Default::default()),
    ] {
        assert!(args.contains(&expected), "{args:?}");
    }
}
