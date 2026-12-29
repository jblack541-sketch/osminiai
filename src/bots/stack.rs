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

pub(super) fn saved(dirs: impl Iterator<Item = PathBuf>) -> Option<Value> {
    let path = dirs.map(|dir| dir.join(".env")).find(|p| p.is_file())?;
    let text = std::fs::read_to_string(path).ok()?;
    let has = |key: &str| {
        text.trim_start_matches('\u{feff}')
            .lines()
            .rev()
            .find_map(|line| {
                let (name, value) = line.split_once('=')?;
                let name = name.trim();
                let name = name.strip_prefix("export ").unwrap_or(name).trim();
                (name == key).then(|| {
                    let value = value.split('#').next().unwrap_or_default().trim();
                    !value.trim_matches(['\'', '"']).trim().is_empty()
                })
            })
            .unwrap_or(false)
    };
    Some(json!({
        "Gemini": has("GEMINI_API_KEY"), "Groq": has("GROQ_API_KEY"),
        "NVIDIA NIM": has("NVIDIA_NIM_API_KEY"), "OpenRouter": has("OPENROUTER_API_KEY"),
        "Modal": has("MODAL_LLM_BASE_URL") && has("MODAL_LLM_API_KEY"),
        "3D": has("MODAL_3D_URL")
    }))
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
            (false, "Switchboard address in use. Click Refresh.")
        }
        None => (false, "No configured Free AI Stack found."),
        Some(_) if last.is_some_and(|t| t.elapsed() < Duration::from_secs(30)) => {
            (false, "Already starting. Try Refresh in a moment.")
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
                    (true, "Starting the switchboard. Try Refresh in a moment.")
                }
                Err(_) => (false, "Start failed. Try starting it by hand."),
            }
        }
    };
    json!({"started":started,"already_running":running,"configured":script.is_some(),"message":message})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setup_message_is_identical_everywhere() {
        let message = include_str!("../ui.html")
            .split_once("id=\"stack-prompt\" class=\"setup-message\">")
            .unwrap()
            .1
            .split_once("</p>")
            .unwrap()
            .0;
        assert!(message.starts_with("Set up my OSminiAI workstation"));
        for doc in [
            include_str!("../../README.md"),
            include_str!("../../free-ai-stack/README.md"),
            include_str!("../../free-ai-stack/AI-INSTALL-PROMPT.md"),
            include_str!("../../docs/proposed-public-setup-page.md"),
        ] {
            let lines: Vec<_> = doc.lines().collect();
            assert!(lines.windows(3).any(|w| w == ["```text", message, "```"]));
        }
        for source in [
            include_str!("../../skills/setup-free-stack.json"),
            include_str!("../../free-ai-stack/skills/setup-free-stack.json"),
            include_str!("../../free-ai-stack/osminiai-skill/setup-free-stack.json"),
        ] {
            let skill: Value = serde_json::from_str(source).unwrap();
            assert_eq!(skill["steps"][0]["args"]["content"], message);
        }
    }
    #[test]
    fn settings_only_reveal_presence() {
        let tmp = tempfile::tempdir().unwrap();
        let check = || saved(std::iter::once(tmp.path().to_owned()));
        assert_eq!(check(), None);
        std::fs::write(tmp.path().join(".env"), "\u{feff}export GEMINI_API_KEY=test\n# GROQ_API_KEY=test\nNVIDIA_NIM_API_KEY='' # empty\nOPENROUTER_API_KEY=\"\"\nMODAL_LLM_BASE_URL=test\nMODAL_3D_URL=test").unwrap();
        let expected = json!({
            "Gemini": true, "Groq": false, "NVIDIA NIM": false,
            "OpenRouter": false, "Modal": false, "3D": true
        });
        assert_eq!(check(), Some(expected));
    }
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
