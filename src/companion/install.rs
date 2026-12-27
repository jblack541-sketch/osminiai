use super::catalog::Search;
use crate::dashboard::DashboardState;
use axum::{extract::State, http::StatusCode, Json};
use serde::Serialize;
use serde_json::{json, Value};
use std::{path::PathBuf, process::Stdio};
use tokio::process::Command;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Installer {
    Npm(&'static str),
    #[cfg(windows)]
    Winget(&'static str),
    Aider,
}
use Installer::*;

const INSTALLERS: &[(&str, Installer)] = &[
    ("Codex", Npm("@openai/codex")),
    ("Claude", Npm("@anthropic-ai/claude-code")),
    ("Gemini", Npm("@google/gemini-cli")),
    ("OpenCode", Npm("opencode-ai")),
    ("Grok", Npm("@xai-official/grok")),
    ("Copilot", Npm("@github/copilot")),
    ("Qwen", Npm("@qwen-code/qwen-code")),
    ("Cline", Npm("cline")),
    ("Continue", Npm("@continuedev/cli")),
    ("Aider", Aider),
    #[cfg(windows)]
    ("Ollama", Winget("Ollama.Ollama")),
    #[cfg(windows)]
    ("Node LTS", Winget("OpenJS.NodeJS.LTS")),
];

#[derive(Default, Clone, Serialize)]
pub(crate) struct Status {
    running: bool,
    message: String,
}

struct Tools {
    node: Option<PathBuf>,
    npm: Option<PathBuf>,
    winget: Option<PathBuf>,
    uv: Option<PathBuf>,
    pipx: Option<PathBuf>,
}
impl Tools {
    fn detect() -> Self {
        let search = Search::system();
        let find = |name: &str| search.candidates(name).find(|p| p.is_absolute());
        let node = find("node");
        let npm = node
            .as_ref()
            .and_then(|p| Some(p.parent()?.join("node_modules/npm/bin/npm-cli.js")))
            .filter(|p| p.is_file())
            .or_else(|| find("npm"));
        Self {
            node,
            npm,
            winget: find("winget"),
            uv: find("uv"),
            pipx: find("pipx"),
        }
    }
    fn command(&self, installer: Installer) -> Option<Command> {
        let mut cmd = match installer {
            Npm(package) => {
                let node = self.node.as_ref()?;
                let npm = self.npm.as_ref()?;
                let mut cmd = if npm.extension().is_some_and(|e| e == "js") {
                    let mut c = Command::new(node);
                    c.arg(npm);
                    c
                } else {
                    Command::new(npm)
                };
                cmd.args(["i", "-g", package]);
                if let Some(dir) = node.parent() {
                    let path = std::env::var_os("PATH").unwrap_or_default();
                    cmd.env(
                        "PATH",
                        std::env::join_paths(
                            std::iter::once(dir.to_owned()).chain(std::env::split_paths(&path)),
                        )
                        .ok()?,
                    );
                }
                cmd
            }
            #[cfg(windows)]
            Winget(id) => {
                let mut c = Command::new(self.winget.as_ref()?);
                c.args([
                    "install",
                    "--id",
                    id,
                    "-e",
                    "--silent",
                    "--disable-interactivity",
                    "--accept-source-agreements",
                    "--accept-package-agreements",
                ]);
                c
            }
            Aider => {
                let mut c = if let Some(uv) = &self.uv {
                    let mut c = Command::new(uv);
                    c.arg("tool");
                    c
                } else {
                    Command::new(self.pipx.as_ref()?)
                };
                c.args(["install", "aider-chat"]);
                c
            }
        };
        #[cfg(windows)]
        cmd.creation_flags(0x08000000);
        cmd.env(crate::native::AGENT_MARKER, "1");
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        Some(cmd)
    }
}

pub(crate) async fn list() -> Json<Value> {
    let tools = Tools::detect();
    let agents: Vec<_> = INSTALLERS
        .iter()
        .filter(|(_, installer)| {
            !matches!(installer, Aider) || tools.uv.is_some() || tools.pipx.is_some()
        })
        .map(|(name, installer)| {
            json!({
                "name": name,
                "available": tools.command(*installer).is_some(),
                "npm": matches!(installer, Npm(_))
            })
        })
        .collect();
    Json(json!({
        "agents": agents,
        "windows": cfg!(windows),
        "node": tools.node.is_some(),
        "npm": tools.npm.is_some(),
        "winget": tools.winget.is_some()
    }))
}

pub(crate) async fn status(State(s): State<DashboardState>) -> Json<Status> {
    Json(s.companion.install().lock().clone())
}
fn lookup(name: &str) -> Option<(&'static str, Installer)> {
    INSTALLERS.iter().copied().find(|(n, _)| *n == name)
}
pub(crate) async fn start(
    State(s): State<DashboardState>,
    Json(input): Json<Value>,
) -> Result<Json<Status>, (StatusCode, &'static str)> {
    let (name, installer) = input["agent"]
        .as_str()
        .and_then(lookup)
        .ok_or((StatusCode::BAD_REQUEST, "No installer for this agent"))?;
    let mut cmd = Tools::detect()
        .command(installer)
        .ok_or((StatusCode::BAD_REQUEST, "Installer unavailable"))?;
    let initial = Status {
        running: true,
        message: format!("Installing {name}"),
    };
    {
        let mut current = s.companion.install().lock();
        if current.running {
            return Err((StatusCode::CONFLICT, "Installation in progress"));
        }
        *current = initial.clone();
    }
    tokio::spawn(async move {
        let report = |state: &str, message: &str| {
            let _ = s.companion.report_from(
                &s.kernel,
                json!({"agent":"Installer","state":state,"message":message}),
                "local",
            );
        };
        report("working", &format!("Installing {name}"));
        let (ok, message) = match cmd.status().await {
            Ok(code) if code.success() => (true, format!("{name} installed")),
            Ok(code) => (false, format!("{name} install failed ({code})")),
            Err(e) => (false, format!("{name} install failed: {e}")),
        };
        report(if ok { "done" } else { "error" }, &message);
        s.companion.auth().invalidate();
        *s.companion.install().lock() = Status {
            running: false,
            message,
        };
    });
    Ok(Json(initial))
}

#[test]
fn installer_lookup_is_fixed() {
    assert_eq!(lookup("Codex").unwrap().1, Npm("@openai/codex"));
    assert_eq!(lookup("Continue").unwrap().1, Npm("@continuedev/cli"));
    assert!(lookup("Codex --force").is_none());
    assert!(lookup("LM Studio").is_none());
    assert_eq!(lookup("Ollama").is_some(), cfg!(windows));
}

#[test]
fn installer_arguments_are_separate() {
    let mut tools = Tools {
        node: Some("node.exe".into()),
        npm: Some("path with spaces/npm-cli.js".into()),
        winget: None,
        uv: None,
        pipx: None,
    };
    let cmd = tools.command(lookup("Codex").unwrap().1).unwrap();
    assert!(cmd
        .as_std()
        .get_envs()
        .any(|(key, value)| key == crate::native::AGENT_MARKER && value == Some("1".as_ref())));
    assert_eq!(cmd.as_std().get_program(), "node.exe");
    assert!(cmd.as_std().get_args().eq([
        "path with spaces/npm-cli.js",
        "i",
        "-g",
        "@openai/codex"
    ]));
    assert!(tools.command(Aider).is_none());
    tools.uv = Some("uv".into());
    assert!(tools.command(Aider).unwrap().as_std().get_args().eq([
        "tool",
        "install",
        "aider-chat"
    ]));
}
