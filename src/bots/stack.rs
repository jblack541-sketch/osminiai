use serde_json::{json, Value};
use std::{
    env,
    net::{SocketAddr, TcpStream},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Mutex,
    thread,
    time::{Duration, Instant},
};

#[cfg(windows)]
const SCRIPTS: [&str; 2] = ["router/start-local.ps1", "start-router.bat"];
#[cfg(not(windows))]
const SCRIPTS: [&str; 2] = ["router/start-local.sh", "start-router.sh"];
const VENV: &str = if cfg!(windows) {
    ".venv/Scripts/litellm.exe"
} else {
    ".venv/bin/litellm"
};

fn candidates(
    home: &Path,
    override_dir: Option<PathBuf>,
    exe_dir: Option<PathBuf>,
    fallback: Option<PathBuf>,
) -> impl Iterator<Item = PathBuf> {
    [
        override_dir,
        Some(home.join("free-ai-stack")),
        exe_dir.map(|p| p.join("free-ai-stack")),
        fallback,
    ]
    .into_iter()
    .flatten()
    .filter(|p| !p.as_os_str().is_empty())
}

fn discover(mut dirs: impl Iterator<Item = PathBuf>) -> Option<PathBuf> {
    dirs.find_map(|dir| {
        if !dir.join(".env").is_file() || !dir.join(VENV).is_file() {
            return None;
        }
        let root = std::path::absolute(dir).ok()?;
        SCRIPTS.iter().map(|s| root.join(s)).find(|s| s.is_file())
    })
}

pub(super) fn directories(home: &Path) -> impl Iterator<Item = PathBuf> {
    #[cfg(windows)]
    let fallback = Some(PathBuf::from(r"C:\AI\osminiai-free-stack"));
    #[cfg(not(windows))]
    let fallback = env::var_os("HOME").map(|p| PathBuf::from(p).join("osminiai-free-stack"));
    candidates(
        home,
        env::var_os("OSMINIAI_FREE_STACK_DIR").map(Into::into),
        env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_owned)),
        fallback,
    )
}

pub(super) fn launcher(home: &Path) -> Option<PathBuf> {
    discover(directories(home))
}

fn enabled(value: Option<&str>) -> bool {
    value != Some("0")
}

pub(crate) fn autostart(home: PathBuf) {
    if !cfg!(test) && enabled(env::var("OSMINIAI_AUTOSTART_FREE_STACK").ok().as_deref()) {
        let _ = thread::Builder::new().spawn(move || {
            if !listening(ROUTER) {
                start(&home);
            }
        });
    }
}

const ROUTER: SocketAddr = SocketAddr::V4(std::net::SocketAddrV4::new(
    std::net::Ipv4Addr::LOCALHOST,
    4000,
));
fn listening(addr: SocketAddr) -> bool {
    TcpStream::connect_timeout(&addr, Duration::from_millis(250)).is_ok()
}

fn command(script: &Path) -> Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let mut cmd = if script.ends_with(SCRIPTS[0]) {
            let mut cmd = Command::new("powershell.exe");
            cmd.args([
                "-NoProfile",
                "-ExecutionPolicy",
                "Bypass",
                "-WindowStyle",
                "Hidden",
                "-File",
            ])
            .arg(script);
            cmd
        } else {
            let mut cmd = Command::new("cmd.exe");
            cmd.args(["/D", "/C", "start-router.bat"]);
            cmd
        };
        cmd.creation_flags(0x08000000);
        cmd
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let mut cmd = Command::new("bash");
        cmd.arg(script);
        // setsid is async-signal-safe and detaches from the controlling terminal.
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() < 0 {
                    Err(std::io::Error::last_os_error())
                } else {
                    Ok(())
                }
            });
        }
        cmd
    }
}

pub(super) fn start(home: &Path) -> Value {
    // Serialize probes and cover the delay before LiteLLM binds its socket.
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    let script = launcher(home);
    let running = listening(ROUTER);
    let (started, message) = match &script {
        _ if running => {
            *last = None;
            (false, "Port 4000 is already listening.")
        }
        None => (false, "No configured Free AI Stack found."),
        Some(_) if last.is_some_and(|t| t.elapsed() < Duration::from_secs(30)) => {
            (false, "Router startup already requested.")
        }
        Some(path) => {
            let parent = path.parent().unwrap();
            let root = if path.ends_with(SCRIPTS[0]) {
                parent.parent().unwrap()
            } else {
                parent
            };
            match command(path)
                .current_dir(root)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
            {
                Ok(mut child) => {
                    *last = Some(Instant::now());
                    let _ = thread::Builder::new().spawn(move || {
                        let _ = child.wait();
                    });
                    (true, "Router startup requested.")
                }
                Err(_) => (false, "Could not launch the router."),
            }
        }
    };
    json!({"started":started,"already_running":running,"configured":script.is_some(),"message":message})
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn discovery_requires_config_and_prefers_override() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let kit = home.join("free-ai-stack");
        let custom = home.join("custom");
        let find = || discover(candidates(home, Some(custom.clone()), None, None));
        for dir in [&kit, &custom] {
            for file in [SCRIPTS[0], VENV] {
                let p = dir.join(file);
                std::fs::create_dir_all(p.parent().unwrap()).unwrap();
                std::fs::write(p, "").unwrap();
            }
            if dir == &kit {
                assert!(find().is_none())
            } else {
                assert_eq!(find(), Some(kit.join(SCRIPTS[0])))
            }
            std::fs::write(dir.join(".env"), "").unwrap();
            assert_eq!(find(), Some(dir.join(SCRIPTS[0])));
        }
    }
    #[test]
    fn opt_out() {
        assert!(enabled(None));
        assert!(!enabled(Some("0")));
        assert!(enabled(Some("1")));
    }
    #[test]
    fn detects_listener() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        assert!(listening(listener.local_addr().unwrap()));
    }
}
