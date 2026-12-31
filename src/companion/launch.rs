use super::{parse, CompanionHub};
use crate::dashboard::{localhost_request, DashboardState};
use axum::{
    extract::{ConnectInfo, Request, State},
    http::{header, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
    Extension, Json,
};
use serde_json::{json, Value};
use std::{io, net::SocketAddr, path::PathBuf, process::Stdio};

use super::catalog::{executable, Search, TOOLS};

pub(crate) async fn local(
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    req: Request,
    next: Next,
) -> Response {
    let h = req.headers();
    if !localhost_request(h)
        || peer.is_some_and(|Extension(ConnectInfo(addr))| !addr.ip().is_loopback())
        || h.get(header::ORIGIN).is_some_and(|origin| {
            origin.as_bytes().strip_prefix(b"http://") != h.get(header::HOST).map(|v| v.as_bytes())
        })
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    next.run(req).await
}

type Reply = Result<Json<Value>, (StatusCode, &'static str)>;
const BAD: (StatusCode, &str) = (StatusCode::BAD_REQUEST, "Invalid agent or command");

pub(crate) async fn agents(State(state): State<DashboardState>) -> Reply {
    let hub = state.companion;
    let sessions = hub.scanner().lock().rows();
    let runs = json!(*hub.runs().lock());
    Ok(Json(json!({
        "agents": hub.history(),
        "runs": runs,
        "sessions": sessions,
        "auto": hub.prefs().auto_narrate
    })))
}

pub(crate) async fn update_agent(
    State(state): State<DashboardState>,
    Json(input): Json<Value>,
) -> Reply {
    let hub = &state.companion;
    if let Some(on) = input["auto"].as_bool() {
        hub.auto(on);
        return agents(State(state)).await;
    }
    if let Some(id) = input["session"].as_str() {
        hub.scanner()
            .lock()
            .toggle(id, input["on"].as_bool().ok_or(BAD)?);
        return agents(State(state)).await;
    }
    let name = input["agent"]
        .as_str()
        .filter(|n| n.chars().count() <= 40)
        .ok_or(BAD)?;
    if input["clear"] == true {
        hub.clear_agent(name);
    } else {
        hub.mute(name.into(), input["mute"].as_bool().ok_or(BAD)?);
    }
    agents(State(state)).await
}

// npm's Windows shims forward %* through a second cmd parse. For these,
// invoke the native executable or Node script directly so arbitrary prompts stay argv.
pub(super) fn coder_program(
    path: &std::path::Path,
) -> Result<Vec<String>, (StatusCode, &'static str)> {
    if path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("cmd") || ext.eq_ignore_ascii_case("bat"))
    {
        if let Ok(shim) = std::fs::read_to_string(path) {
            if let Some(entry) = shim
                .split('"')
                .find_map(|part| part.strip_prefix(r"%dp0%\node_modules\"))
            {
                let dir = path.parent().ok_or(BAD)?;
                let script = dir.join("node_modules").join(entry);
                if script.is_file() {
                    if is_native_entry(&script) {
                        return Ok(vec![script.to_str().ok_or(BAD)?.into()]);
                    }
                    let node = dir.join("node.exe");
                    let exe = if node.is_file() {
                        node.to_str().ok_or(BAD)?
                    } else {
                        "node.exe"
                    };
                    return Ok(vec![exe.into(), script.to_str().ok_or(BAD)?.into()]);
                }
            }
        }
        return Err(BAD);
    }
    Ok(vec![path.to_str().ok_or(BAD)?.into()])
}

fn is_native_entry(path: &std::path::Path) -> bool {
    use std::io::Read;

    if path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
    {
        return true;
    }
    let mut magic = [0; 2];
    std::fs::File::open(path)
        .and_then(|mut file| file.read_exact(&mut magic))
        .is_ok()
        && magic == *b"MZ"
}

fn append_task_args(args: &mut Vec<String>, cli: &str, task: &str) {
    let flags: &[&str] = match cli {
        "codex" => &["exec", "--json", "--skip-git-repo-check", "--"],
        "claude" => &["--output-format", "stream-json", "--verbose", "-p"],
        "opencode" => &["run", "--format", "json", "--"],
        "agy" => &["--output-format", "stream-json", "-p"],
        "crush" => &["run"],
        "aider" => &["--message"],
        "kimi" => &["--print", "-p"],
        "goose" => &["run", "-t"],
        "amp" => &["-x"],
        "cline" | "ollama" => &[],
        "lms" => &["chat", "-p"],
        _ => &["-p"],
    };
    args.extend(flags.iter().map(|s| s.to_string()));
    args.push(task.into());
    if matches!(cli, "aider" | "lms") {
        args.push("--yes".into())
    }
}

fn custom(line: &str) -> Option<Vec<String>> {
    shlex::split(line).filter(|v| v.first().is_some_and(|p| !p.is_empty()))
}

fn template(line: &str) -> Option<Vec<String>> {
    let parts = custom(line)?;
    let exe = parts[0].rsplit(['/', '\\']).next()?.to_ascii_lowercase();
    if parts[0].contains("{task}")
        || matches!(
            exe.trim_end_matches(".exe"),
            "cmd" | "powershell" | "pwsh" | "sh" | "bash" | "zsh" | "fish" | "dash"
        )
    {
        return None;
    }
    Some(parts)
}

fn expand(mut parts: Vec<String>, task: &str) -> Vec<String> {
    let mut found = false;
    for part in &mut parts[1..] {
        if part.contains("{task}") {
            *part = part.replace("{task}", task);
            found = true
        }
    }
    if !found {
        parts.push(task.into())
    }
    parts
}

fn resolve(search: &Search, exe: &str) -> Option<PathBuf> {
    let path = PathBuf::from(exe);
    if path.components().count() > 1 {
        return executable(&path).then_some(path);
    }
    search
        .bins
        .iter()
        .map(|dir| dir.join(exe))
        .find(|p| executable(p) && (!cfg!(windows) || p.extension().is_some()))
        .or_else(|| search.candidates(exe).next())
}

pub(crate) async fn save_custom(
    State(state): State<DashboardState>,
    Json(input): Json<Value>,
) -> Reply {
    let name = input["name"].as_str().ok_or(BAD)?.trim();
    if name.is_empty()
        || name.chars().count() > 40
        || TOOLS
            .iter()
            .any(|(n, c, _)| n.eq_ignore_ascii_case(name) || c.eq_ignore_ascii_case(name))
    {
        return Err(BAD);
    }
    let line = if input["remove"] == true {
        None
    } else {
        let line = input["template"].as_str().ok_or(BAD)?;
        template(line).ok_or(BAD)?;
        Some(line.into())
    };
    state.companion.set_custom(name.into(), line);
    Ok(Json(json!({"ok":true})))
}

pub(crate) async fn coders(State(state): State<DashboardState>) -> Reply {
    let scan = tokio::task::spawn_blocking(move || {
        let search = Search::for_home(&state.kernel.config().home);
        let mut agents = vec![];
        for &(name, cli, config) in TOOLS {
            if let Some(a) = search.inspect(name, cli, config) {
                agents.push(json!({
                    "name":name, "cli":cli, "launchable":a.program.is_some(), "note":a.note
                }));
            }
        }
        for (name, line) in state.companion.prefs().custom_agents {
            let available = template(&line)
                .and_then(|p| resolve(&search, &p[0]))
                .is_some_and(|p| coder_program(&p).is_ok());
            let note = if available {
                ""
            } else {
                "Cannot start · Check the executable in the saved command"
            };
            agents.push(json!({"name":name,"custom":true,"launchable":available,"note":note}));
        }
        agents
    });
    let agents = tokio::time::timeout(std::time::Duration::from_secs(6), scan)
        .await
        .map_err(|_| {
            (
                StatusCode::REQUEST_TIMEOUT,
                "Couldn’t check agents · Scanning program folders timed out",
            )
        })?
        .map_err(|_| BAD)?;
    Ok(Json(json!({"agents":agents})))
}

pub(crate) async fn launch(State(state): State<DashboardState>, Json(input): Json<Value>) -> Reply {
    let mut plan = None;
    let (description, args, opencode) = if let Some(line) = input["command"].as_str() {
        let mut parts = custom(line).ok_or(BAD)?;
        let opencode = is_opencode(&parts[0]);
        if cfg!(windows) {
            let path = resolve(&Search::system(), &parts[0]).ok_or(BAD)?;
            parts.splice(..1, coder_program(&path)?);
        }
        ("Custom command".to_string(), parts, opencode)
    } else {
        let agent = input["agent"].as_str().ok_or(BAD)?;
        let task = input["task"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .ok_or(BAD)?;
        let search = Search::for_home(&state.kernel.config().home);
        if let Some(line) = state.companion.prefs().custom_agents.get(agent) {
            let parts = template(line).ok_or(BAD)?;
            let path = resolve(&search, &parts[0]).ok_or(BAD)?;
            let mut args = coder_program(&path)?;
            args.extend(expand(parts, task).into_iter().skip(1));
            (agent.into(), args, is_opencode(path.as_os_str()))
        } else {
            let &(name, cli, config) = TOOLS
                .iter()
                .find(|(n, c, _)| n.eq_ignore_ascii_case(agent) || c.eq_ignore_ascii_case(agent))
                .ok_or(BAD)?;
            let mut args = search
                .inspect(name, cli, config)
                .and_then(|a| a.program)
                .ok_or(BAD)?;
            if matches!(
                cli,
                "codex" | "claude" | "opencode" | "agy" | "grok" | "copilot" | "gemini"
            ) {
                let mut p = Plan {
                    cli,
                    program: args.clone(),
                    session: None,
                };
                if matches!(cli, "grok" | "copilot" | "gemini") {
                    let session = uuid::Uuid::new_v4().to_string();
                    args.extend(["--session-id".into(), session.clone()]);
                    p.session = Some(session);
                }
                plan = Some(p);
            }
            append_task_args(&mut args, cli, task);
            (name.into(), args, cli == "opencode")
        }
    };
    let hub = &state.companion;
    let id = uuid::Uuid::new_v4().to_string();
    let mut runs = hub.runs().lock();
    let mut run = Run {
        id: id.clone(),
        agent: description.clone(),
        pid: 0,
        task: input
            .get("command")
            .unwrap_or(&input["task"])
            .as_str()
            .unwrap_or_default()
            .into(),
        started: super::discovery::now(),
        status: "running",
        unavailable: plan
            .is_none()
            .then_some("This command has no verified way to resume a conversation."),
        plan,
        queue: Default::default(),
    };
    start_turn(state.clone(), &mut run, args, opencode, None)?;
    runs.push(run);
    Ok(Json(
        json!({"ok":true,"id":id,"command":format!("{description} with Mini")}),
    ))
}

struct Plan {
    cli: &'static str,
    program: Vec<String>,
    session: Option<String>,
}
impl Plan {
    fn resume(&self, text: &str) -> Option<Vec<String>> {
        let session = self.session.as_deref()?;
        let mut args = self.program.clone();
        // Some CLIs parse an option-looking prompt as another flag.
        let literal;
        let text =
            if text.starts_with('-') && matches!(self.cli, "agy" | "copilot" | "gemini" | "grok") {
                literal = format!(" {text}");
                literal.as_str()
            } else {
                text
            };
        let flags: &[&str] = match self.cli {
            "codex" => &[
                "exec",
                "resume",
                "--json",
                "--skip-git-repo-check",
                session,
                "--",
                text,
            ],
            "opencode" => &["run", "--format", "json", "--session", session, "--", text],
            "claude" => &[
                "--output-format",
                "stream-json",
                "--verbose",
                "--resume",
                session,
                "-p",
                "--",
                text,
            ],
            "agy" => &[
                "--output-format",
                "stream-json",
                "--conversation",
                session,
                "-p",
                text,
            ],
            "copilot" | "gemini" | "grok" => &["--resume", session, "-p", text],
            _ => return None,
        };
        args.extend(flags.iter().map(|s| s.to_string()));
        Some(args)
    }
}
pub(super) fn queue(
    state: &DashboardState,
    id: &str,
    mid: &str,
    text: String,
) -> Result<(), StatusCode> {
    let mut runs = state.companion.runs().lock();
    let run = runs
        .iter_mut()
        .find(|r| r.id == id && r.unavailable.is_none())
        .ok_or(StatusCode::CONFLICT)?;
    if run.queue.len() >= 16 {
        return Err(StatusCode::BAD_REQUEST);
    }
    state.companion.team().queue(id, &run.agent, mid, &text)?;
    run.queue.push_back((mid.into(), text));
    if run.status != "running" {
        next_turn(state, run)
    }
    Ok(())
}
fn next_turn(state: &DashboardState, r: &mut Run) {
    while let Some((mid, text)) = r.queue.pop_front() {
        if r.unavailable.is_none() {
            if let Some(p) = &r.plan {
                if let Some(args) = p.resume(&text) {
                    let opencode = p.cli == "opencode";
                    if start_turn(state.clone(), r, args, opencode, Some(mid.clone())).is_ok() {
                        state.companion.team().progress(&mid, "running", "");
                        return;
                    }
                }
            }
        }
        state.companion.team().progress(
            &mid,
            "not sent",
            r.unavailable.unwrap_or("Could not resume this run"),
        );
    }
}
fn start_turn(
    state: DashboardState,
    run: &mut Run,
    args: Vec<String>,
    opencode: bool,
    mid: Option<String>,
) -> Result<(), (StatusCode, &'static str)> {
    let hub = &state.companion;
    let id = run.id.clone();
    let description = run.agent.clone();
    let cli = run.plan.as_ref().map(|p| p.cli);
    let dir = hub.logs();
    std::fs::create_dir_all(&dir).map_err(failure)?;
    let mut options = std::fs::OpenOptions::new();
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let file = options
        .create_new(mid.is_none())
        .append(true)
        .open(dir.join(format!("{id}.log")))
        .map_err(failure)?;
    let mut cmd = tokio::process::Command::new(&args[0]);
    // Winget can install Node after this process inherited its PATH.
    #[cfg(windows)]
    if args[0] == "node.exe" {
        if let Some(node) = Search::system()
            .candidates("node")
            .find(|p| p.ends_with("node.exe"))
        {
            cmd = tokio::process::Command::new(node);
        }
    }
    if opencode {
        opencode_env(
            &mut cmd,
            &state.kernel.config().home,
            std::env::var_os("OPENCODE_DB"),
        )
        .map_err(failure)?;
    }
    let is_ollama_bin = cli == Some("ollama")
        || std::path::Path::new(&args[0])
            .file_stem()
            .and_then(|s| s.to_str())
            .is_some_and(|s| s.eq_ignore_ascii_case("ollama"));
    if is_ollama_bin {
        cmd.env("OLLAMA_FLASH_ATTENTION", "1")
            .env("OLLAMA_KV_CACHE_TYPE", "q8_0");
    }
    #[cfg(windows)]
    cmd.creation_flags(0x08000000);
    #[cfg(unix)]
    cmd.process_group(0);
    if hub.shutdown_requested() {
        return Err(BAD);
    }
    let secrets = crate::secrets::Store::load(&state.kernel.config().home)
        .map_err(|_| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "Cannot load private settings",
            )
        })?
        .with_tokens([hub.team().token(), hub.prefs().remote_token]);
    let mut child = cmd
        .env(crate::native::AGENT_MARKER, "1")
        .args(&args[1..])
        // Codex probes non-terminal stdin even with a positional prompt.
        // The null device gives it immediate EOF without a pipe writer.
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(failure)?;
    let pid = child.id().unwrap();
    run.pid = pid;
    run.status = "running";
    tokio::spawn(async move {
        let hub = &state.companion;
        hub.begin_request();
        let file = parking_lot::Mutex::new(file);
        let (tx, mut rx) = tokio::sync::watch::channel(None);
        let out = child.stdout.take().unwrap();
        let err = child.stderr.take().unwrap();
        let report = |status: &str, field: &str, text: &str| {
            let _ = hub.report_from(
                &state.kernel,
                json!({"agent":description,"state":status,(field):text}),
                "local",
            );
        };
        let speak = async {
            let mut t = parse::Throttle::default();
            loop {
                tokio::select! {
                    result = rx.changed() => {
                        if result.is_err() { break }
                        if let Some(update) = rx.borrow_and_update().clone() {
                            t.pending.offer(update);
                        }
                    }
                    _ = tokio::time::sleep(std::time::Duration::from_secs(1)), if t.pending.next.is_some() => {}
                }
                if let Some(u) = t.ready(std::time::Duration::from_secs(12)) {
                    report(
                        if u.kind == parse::Kind::Error {
                            "error"
                        } else {
                            "working"
                        },
                        if u.kind == parse::Kind::Thinking {
                            "thinking"
                        } else {
                            "message"
                        },
                        &u.text,
                    )
                }
            }
        };
        let (output, _, _) = tokio::join!(
            drain(out, &file, tx.clone(), cli, &secrets),
            drain(err, &file, tx, None, &secrets),
            speak
        );
        let ok = child.wait().await.is_ok_and(|s| s.success());
        let mut runs = hub.runs().lock();
        if let Some(r) = runs.iter_mut().find(|r| r.id == id) {
            if r.status == "running" {
                r.status = if ok { "done" } else { "error" };
                if let Some(p) = &mut r.plan {
                    if p.session.is_none() {
                        p.session = output.session;
                    }
                    if p.session.is_none() || (!ok && mid.is_none()) {
                        r.unavailable =
                            Some("The first turn failed or returned no usable session ID.");
                    }
                }
                report(r.status, "message", if ok { "Done" } else { "Failed" });
            } else {
                r.unavailable = Some("This run was stopped.");
            }
            if let Some(mid) = mid {
                hub.team().progress(&mid, r.status, &output.reply);
            }
            next_turn(&state, r);
        }
        hub.end_request();
    });
    Ok(())
}
#[derive(Default)]
struct Output {
    session: Option<String>,
    reply: String,
}
impl Output {
    fn read(&mut self, cli: &str, line: &str) {
        if matches!(cli, "copilot" | "gemini" | "grok") {
            if self.reply.len() < 32768 {
                self.reply.push_str(line);
            }
            return;
        }
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            return;
        };
        let event = v["type"].as_str().unwrap_or("");
        let session = match (cli, event) {
            ("codex", "thread.started") => v["thread_id"].as_str(),
            ("claude", "system" | "result") => v["session_id"].as_str(),
            ("opencode", "step_start" | "text" | "step_finish") => v["sessionID"].as_str(),
            ("agy", "system" | "init" | "result") => {
                v["conversation_id"].as_str().or(v["session_id"].as_str())
            }
            _ => None,
        };
        if let Some(s) = session.filter(|s| {
            s.len() <= 128
                && if cli == "opencode" {
                    s.starts_with("ses_")
                        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                } else {
                    uuid::Uuid::parse_str(s).is_ok()
                }
        }) {
            self.session.get_or_insert_with(|| s.into());
        }
        let answer = match event {
            "item.completed" if v["item"]["type"] == "agent_message" => v["item"]["text"].as_str(),
            "result" => v["result"].as_str(),
            "text" => v["part"]["text"].as_str(),
            "assistant" => v.pointer("/message/content/0/text").and_then(Value::as_str),
            _ => None,
        };
        if let Some(s) = answer {
            self.reply = s.into();
        }
    }
}
async fn drain(
    mut pipe: impl tokio::io::AsyncRead + Unpin,
    file: &parking_lot::Mutex<std::fs::File>,
    tx: tokio::sync::watch::Sender<Option<parse::Update>>,
    cli: Option<&str>,
    secrets: &crate::secrets::Store,
) -> Output {
    let mut pending = Vec::new();
    let mut output = Output::default();
    use io::Write;
    use tokio::io::AsyncReadExt;
    let mut buf = [0; 8192];
    let mut line = Vec::new();
    loop {
        let n = pipe.read(&mut buf).await.unwrap_or(0);
        pending.extend_from_slice(&buf[..n]);
        let clean = secrets.filter(&mut pending, n == 0);
        let _ = file.lock().write_all(&clean);
        for part in clean.split_inclusive(|b| *b == 10) {
            if line.len() < 1048576 {
                line.extend_from_slice(part)
            }
            if part.ends_with(b"\n") {
                if let Some(cli) = cli {
                    output.read(cli, &String::from_utf8_lossy(&line));
                }
                if let Some(u) = parse::line(&String::from_utf8_lossy(&line)) {
                    tx.send_replace(Some(u));
                }
                line.clear();
            }
        }
        if n == 0 {
            if let Some(cli) = cli {
                output.read(cli, &String::from_utf8_lossy(&line));
            }
            if let Some(u) = parse::line(&String::from_utf8_lossy(&line)) {
                tx.send_replace(Some(u));
            }
            break;
        }
    }
    output
}
fn failure(_: io::Error) -> (StatusCode, &'static str) {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        "Cannot run command or access log",
    )
}
#[derive(serde::Serialize)]
pub(super) struct Run {
    unavailable: Option<&'static str>,
    #[serde(skip)]
    plan: Option<Plan>,
    #[serde(skip)]
    queue: std::collections::VecDeque<(String, String)>,
    id: String,
    #[serde(skip)]
    pid: u32,
    agent: String,
    task: String,
    started: u64,
    status: &'static str,
}
impl Run {
    pub(crate) fn watch_id(&self) -> &str {
        &self.id
    }
    pub(crate) fn stop(&mut self) -> io::Result<()> {
        if self.status == "running" {
            #[cfg(unix)]
            if unsafe { libc::kill(-(self.pid as i32), libc::SIGKILL) } != 0 {
                return Err(io::Error::last_os_error());
            }
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                if !std::process::Command::new("taskkill.exe")
                    .env(crate::native::AGENT_MARKER, "1")
                    .creation_flags(0x08000000)
                    .args(["/T", "/F", "/PID", &self.pid.to_string()])
                    .status()?
                    .success()
                {
                    return Err(io::Error::other("taskkill failed"));
                }
            }
            self.status = "stopped";
            self.unavailable = Some("This run was stopped.");
        }
        Ok(())
    }
}
pub(crate) fn shutdown(h: &CompanionHub) {
    for r in h.runs().lock().iter_mut() {
        let _ = r.stop();
    }
}
use axum::extract::{Path, Query};
pub(crate) async fn list(State(s): State<DashboardState>) -> Reply {
    Ok(Json(json!({"runs":*s.companion.runs().lock()})))
}
const MISSING: (StatusCode, &str) = (StatusCode::NOT_FOUND, "Run not found");
pub(crate) fn export_log(hub: &CompanionHub, id: &str) -> Option<std::fs::File> {
    if !hub.runs().lock().iter().any(|r| r.id == id) {
        return None;
    }
    let root = hub.logs().canonicalize().ok()?;
    let path = crate::host::checked(&root, std::path::Path::new(&format!("{id}.log"))).ok()?;
    crate::transfer::reject_hardlinks(&path).ok()?;
    std::fs::File::open(path).ok()
}
#[cfg(test)]
pub(crate) fn record_test_run(hub: &CompanionHub, id: &str, content: &str) {
    let logs = hub.logs();
    std::fs::create_dir_all(&logs).unwrap();
    std::fs::write(logs.join(format!("{id}.log")), content).unwrap();
    hub.runs().lock().push(Run {
        unavailable: None,
        plan: None,
        queue: Default::default(),
        id: id.into(),
        pid: 0,
        agent: "codex".into(),
        task: "test".into(),
        started: 1,
        status: "done",
    });
}
pub(crate) async fn stop(State(s): State<DashboardState>, Path(id): Path<String>) -> Reply {
    s.companion
        .runs()
        .lock()
        .iter_mut()
        .find(|r| r.id == id)
        .ok_or(MISSING)?
        .stop()
        .map_err(failure)?;
    Ok(Json(json!({"ok":true})))
}
#[derive(serde::Deserialize)]
pub(crate) struct Offset {
    #[serde(default)]
    offset: u64,
}
pub(crate) async fn log(
    State(s): State<DashboardState>,
    Path(id): Path<String>,
    Query(q): Query<Offset>,
) -> Reply {
    use io::{Read, Seek, SeekFrom};
    if !s.companion.runs().lock().iter().any(|r| r.id == id) {
        return Err(MISSING);
    }
    let mut f =
        std::fs::File::open(s.companion.logs().join(format!("{id}.log"))).map_err(failure)?;
    f.seek(SeekFrom::Start(q.offset)).map_err(failure)?;
    let mut bytes = Vec::new();
    f.take(65536).read_to_end(&mut bytes).map_err(failure)?;
    Ok(Json(
        json!({"offset":q.offset+bytes.len() as u64,"text":String::from_utf8_lossy(&bytes)}),
    ))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn background_output_and_stop() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().to_owned();
        let mut config = crate::config::KernelConfig::new(home.clone());
        config.memory_only = true;
        let (hub, _rx) = CompanionHub::new(home.clone(), false);
        let state = DashboardState {
            kernel: crate::Kernel::boot(config).await.unwrap(),
            companion: hub.clone(),
            updater: crate::updater::UpdateHub::new(home, false),
            signin: crate::signin_stream::SignInManager::new(),
        };
        let command = if cfg!(windows) {
            "cmd.exe /d /c 'echo first-%OSMINIAI_AGENT_COMMAND%& echo second>&2& ping -n 21 127.0.0.1'"
        } else {
            "sh -c 'echo first-$OSMINIAI_AGENT_COMMAND; echo second >&2; sleep 20 & wait'"
        };
        let Json(result) = launch(State(state.clone()), Json(json!({"command": command})))
            .await
            .unwrap();
        let id = result["id"].as_str().unwrap().to_owned();
        let mut bytes = String::new();
        for _ in 0..300 {
            let Json(chunk) = log(
                State(state.clone()),
                Path(id.clone()),
                Query(Offset {
                    offset: bytes.len() as u64,
                }),
            )
            .await
            .unwrap();
            bytes.push_str(chunk["text"].as_str().unwrap());
            if bytes.contains("first") && bytes.contains("second") {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let _ = stop(State(state), Path(id)).await.unwrap();
        assert!(bytes.contains("first-1") && bytes.contains("second"), "{bytes:?}");
        assert_eq!(hub.runs().lock()[0].status, "stopped");
        for _ in 0..300 {
            if hub.active_count() == 0 {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!("child pipes stayed open");
    }

    #[tokio::test]
    async fn saved_agent_logs_literal_task() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().to_owned();
        let mut config = crate::config::KernelConfig::new(home.clone());
        config.memory_only = true;
        let (hub, _rx) = CompanionHub::new(home.clone(), false);
        let state = DashboardState {
            kernel: crate::Kernel::boot(config).await.unwrap(),
            companion: hub.clone(),
            updater: crate::updater::UpdateHub::new(home, false),
            signin: crate::signin_stream::SignInManager::new(),
        };
        #[cfg(unix)]
        let template_cmd = "/usr/bin/printf '[%s]' {task}".to_string();
        #[cfg(windows)]
        let template_cmd = {
            let script = dir.path().join("literal.js");
            std::fs::write(
                &script,
                "WScript.StdOut.Write('[' + WScript.Arguments(0) + ']');\r\n",
            )
            .unwrap();
            format!("cscript.exe //Nologo //B '{}' {{task}}", script.display())
        };
        let _ = save_custom(
            State(state.clone()),
            Json(json!({
                "name":"Literal", "template":template_cmd
            })),
        )
        .await
        .unwrap();
        let task = "two words $(echo unsafe) | cat ; &";
        let Json(result) = launch(
            State(state.clone()),
            Json(json!({
                "agent":"Literal", "task":task
            })),
        )
        .await
        .unwrap();
        for _ in 0..500 {
            if hub.runs().lock()[0].status != "running" {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let id = result["id"].as_str().unwrap().to_owned();
        let Json(chunk) = log(State(state), Path(id), Query(Offset { offset: 0 }))
            .await
            .unwrap();
        assert_eq!(chunk["text"], format!("[{task}]"));
    }

    #[test]
    fn batch_tasks_bypass_cmd() {
        let dir = tempfile::tempdir().unwrap();
        let shim = dir.path().join("codex.cmd");

        std::fs::write(&shim, "@echo %*").unwrap();
        assert!(coder_program(&shim).is_err());
        let modules = dir.path().join("node_modules");
        std::fs::create_dir(&modules).unwrap();
        std::fs::write(modules.join("main.js"), "").unwrap();
        std::fs::write(&shim, r#"node "%dp0%\node_modules\main.js" %*"#).unwrap();
        assert_eq!(
            coder_program(&shim).unwrap(),
            ["node.exe", modules.join("main.js").to_str().unwrap()]
        );
    }

    #[test]
    fn native_npm_entries_bypass_node() {
        let dir = tempfile::tempdir().unwrap();
        let shim = dir.path().join("opencode.cmd");
        let modules = dir.path().join("node_modules");
        std::fs::create_dir(&modules).unwrap();
        for (name, contents) in [("opencode.exe", ""), ("opencode", "MZ...")] {
            let entry = modules.join(name);
            std::fs::write(&entry, contents).unwrap();
            std::fs::write(&shim, format!(r#""%dp0%\node_modules\{name}" %*"#)).unwrap();
            assert_eq!(coder_program(&shim).unwrap(), [entry.to_str().unwrap()]);
        }
    }

    #[test]
    fn codex_accepts_tasks_outside_git_repos() {
        let mut args = Vec::new();
        let task = "--literal & echo %PATH%";
        append_task_args(&mut args, "codex", task);
        assert_eq!(
            args,
            ["exec", "--json", "--skip-git-repo-check", "--", task]
        );
    }

    #[test]
    fn argv() {
        assert_eq!(
            custom(r#"tool "two words" 'a & b' |"#).unwrap(),
            ["tool", "two words", "a & b", "|"]
        );
        assert!(custom("tool '").is_none());
        assert!(custom(" ").is_none());
    }
    #[test]
    fn custom_prefs_and_argv() {
        let dir = tempfile::tempdir().unwrap();
        let (hub, _) = CompanionHub::new(dir.path().into(), false);
        let line = "tool 'two words' {task} |";
        hub.set_custom("Example".into(), Some(line.into()));
        let (loaded, _) = CompanionHub::new(dir.path().into(), false);
        let task = r#"hello & $(echo test) "quoted" ; %PATH%"#;
        assert_eq!(
            expand(
                template(&loaded.prefs().custom_agents["Example"]).unwrap(),
                task
            ),
            ["tool", "two words", task, "|"]
        );
        assert_eq!(expand(template("tool").unwrap(), task), ["tool", task]);
        assert!(template("cmd.exe /c {task}").is_none());
        loaded.set_custom("Example".into(), None);
        assert!(CompanionHub::new(dir.path().into(), false)
            .0
            .prefs()
            .custom_agents
            .is_empty());
    }
    #[test]
    fn detection() {
        let dir = tempfile::tempdir().unwrap();
        let mut search = Search {
            home: dir.path().into(),
            ..Default::default()
        };
        search.user_bins();
        let bin = dir.path().join(".local/bin");
        std::fs::create_dir_all(&bin).unwrap();
        let target = bin.join(if cfg!(windows) { "codex.exe" } else { "codex" });
        std::fs::write(&target, "").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        assert!(search
            .inspect("Codex", "codex", ".codex")
            .unwrap()
            .program
            .is_some());
        std::fs::create_dir(dir.path().join(".grok")).unwrap();
        let grok = search.inspect("Grok", "grok", ".grok").unwrap();
        assert!(grok.program.is_none());
        assert_eq!(
            grok.note,
            "Not installed · Its command-line tool isn’t on this computer"
        );
        std::fs::create_dir_all(dir.path().join(".gemini/antigravity")).unwrap();
        let agy = search
            .inspect("Antigravity", "agy", ".gemini/antigravity")
            .unwrap();
        assert!(agy.program.is_none());
        assert_eq!(
            agy.note,
            "Not installed · Needs the agy command-line tool (the Antigravity desktop app alone isn’t enough)"
        );
    }
}

fn is_opencode(exe: impl AsRef<std::ffi::OsStr>) -> bool {
    std::path::Path::new(&exe)
        .file_stem()
        .is_some_and(|s| s.eq_ignore_ascii_case("opencode"))
}

pub(super) fn opencode_env(
    cmd: &mut tokio::process::Command,
    home: &std::path::Path,
    existing: Option<std::ffi::OsString>,
) -> io::Result<()> {
    if existing.is_none() {
        let dir = std::path::absolute(home.join("opencode"))?;
        std::fs::create_dir_all(&dir)?;
        cmd.env("OPENCODE_DB", dir.join("opencode.db"));
    }
    Ok(())
}

#[test]
fn opencode_database_is_private_unless_overridden() {
    let home = tempfile::tempdir().unwrap();
    let mut cmd = tokio::process::Command::new("opencode");
    opencode_env(&mut cmd, home.path(), Some(":memory:".into())).unwrap();
    assert_eq!(cmd.as_std().get_envs().count(), 0); // inherit unchanged
    let dir = home.path().join("opencode");
    assert!(!dir.exists());
    opencode_env(&mut cmd, home.path(), None).unwrap();
    assert!(dir.is_dir());
    let (key, value) = cmd.as_std().get_envs().next().unwrap();
    assert_eq!(key, "OPENCODE_DB");
    assert_eq!(value.unwrap(), dir.join("opencode.db"));
}
#[test]
fn resume_exact_session() {
    let id = uuid::Uuid::new_v4().to_string();
    let text = "two words & more";
    for (cli, event, flag) in [
        (
            "codex",
            json!({"type":"thread.started","thread_id":id}),
            "resume",
        ),
        (
            "claude",
            json!({"type":"system","session_id":id}),
            "--resume",
        ),
        (
            "opencode",
            json!({"type":"step_start","sessionID":format!("ses_{}",id.replace('-',""))}),
            "--session",
        ),
        (
            "agy",
            json!({"type":"init","conversation_id":id}),
            "--conversation",
        ),
    ] {
        let mut out = Output::default();
        let mut plan = Plan {
            cli,
            program: vec![cli.into()],
            session: None,
        };
        assert!(plan.resume(text).is_none());
        out.read(cli, &event.to_string());
        plan.session = out.session;
        let args = plan.resume(text).unwrap();
        assert!(args.contains(&plan.session.unwrap()) && args.iter().any(|a| a == flag));
        assert_eq!(args.last().unwrap(), text);
        assert!(!args
            .iter()
            .any(|a| a.contains("dangerous") || a == "--last" || a == "--yes"));
    }
}
