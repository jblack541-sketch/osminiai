use super::{
    catalog::{Search, TOOLS},
    launch,
};
use crate::dashboard::DashboardState;
use axum::{extract::State, http::StatusCode, Json};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    io::{self, Read, Write},
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};
use tokio::{
    sync::mpsc,
    time::{sleep, timeout},
};

#[cfg(windows)]
mod conpty;

#[derive(Clone, Copy)]
struct Method {
    name: &'static str,
    login: &'static [&'static str],
    check: &'static [&'static str],
}
const METHODS: [Method; 7] = [
    Method {
        name: "Codex",
        login: &["login"],
        check: &["login", "status"],
    },
    Method {
        name: "Claude",
        login: &["auth", "login"],
        check: &["auth", "status", "--json"],
    },
    Method {
        name: "Gemini",
        login: &["--skip-trust"],
        check: &[],
    },
    Method {
        name: "OpenCode",
        login: &["auth", "login"],
        check: &["auth", "list"],
    },
    Method {
        name: "Antigravity",
        login: &["login"],
        check: &["models"],
    },
    Method {
        name: "Grok",
        login: &["login", "--oauth"],
        check: &["models"],
    },
    Method {
        name: "Copilot",
        login: &["login"],
        check: &[],
    },
];

/// Long enough to sign in, enter a second factor and come back.
const LOGIN_TIMEOUT: Duration = Duration::from_secs(15 * 60);

/// A sign-in program that is still waiting for the browser must be left alone.
trait Running: Send {
    /// `None` while running, then whether it exited successfully.
    fn exited(&mut self) -> Option<bool>;
}
fn waiting(agent: &str) -> String {
    format!("Waiting for you to finish signing in to {agent} in your browser.")
}

#[derive(Default, Clone, Serialize)]
pub(crate) struct Flow {
    running: bool,
    message: String,
    #[serde(skip)]
    changed: Option<Instant>,
}
#[cfg(windows)]
impl super::hub::CompanionHub {
    pub(super) fn desktop_status(&self) -> super::hub::CompanionStatus {
        let mut status = self.snapshot_status();
        let flow = self.auth().flow.lock();
        if let Some(t) = flow.changed.filter(|t| t.elapsed().as_secs() < 15) {
            status.speech_text.clone_from(&flow.message);
            status.announcement=None;
            status.bubble_text.clone_from(&flow.message);
            status.bubble_agent.clear();
            status.talking = status.talking_summary && t.elapsed().as_secs() < 5;
        }
        status
    }
}
fn program(search: &Search, agent: &str) -> Option<Vec<String>> {
    let &(name, cli, config) = TOOLS.iter().find(|t| t.0 == agent)?;
    #[allow(unused_mut)]
    let mut args = search.inspect(name, cli, config)?.executable?;
    #[cfg(windows)]
    if args[0] == "node.exe" {
        args[0] = search
            .candidates("node")
            .find(|p| p.ends_with("node.exe"))?
            .to_str()?
            .into();
    }
    Some(args)
}
fn command(args: &[String], m: Method, home: &Path) -> io::Result<Command> {
    let mut cmd = tokio::process::Command::new(&args[0]);
    cmd.env(crate::native::AGENT_MARKER, "1");
    cmd.args(&args[1..]);
    if m.name == "OpenCode" {
        launch::opencode_env(&mut cmd, home, std::env::var_os("OPENCODE_DB"))?;
    }
    #[cfg(windows)]
    cmd.creation_flags(0x08000000);
    Ok(cmd.into_std())
}
fn plain(bytes: &[u8]) -> String {
    let mut out = String::new();
    let decoded = String::from_utf8_lossy(bytes);
    let mut chars = decoded.chars();
    while let Some(c) = chars.next() {
        if c != '\x1b' {
            out.push(c);
            continue;
        }
        match chars.next() {
            // Cursor moves separate words on screen, so keep them apart here too.
            Some('[') => match chars.find(|c| ('@'..='~').contains(c)) {
                Some('H' | 'f' | 'E' | 'B') => out.push('\n'),
                Some('C' | 'G') => out.push(' '),
                _ => {}
            },
            // Window titles and links end with BEL or ESC \\.
            Some(']') => {
                chars.find(|c| matches!(c, '\x07' | '\x1b'));
                out.push('\n');
            }
            _ => {}
        }
    }
    out
}
fn parse(name: &str, ok: bool, stdout: &[u8], stderr: &[u8]) -> Option<bool> {
    #[derive(Deserialize)]
    struct Claude {
        #[serde(rename = "loggedIn")]
        logged_in: bool,
    }
    match name {
        "Antigravity" | "Grok" => {
            let text = format!("{} {}", plain(stdout), plain(stderr)).to_ascii_lowercase();
            if text.contains("please sign in") || text.contains("not authenticated") {
                Some(false)
            } else if ok && !plain(stdout).trim().is_empty() && !text.contains("error:") {
                Some(true)
            } else {
                None
            }
        }
        "Claude" => Some(serde_json::from_slice::<Claude>(stdout).ok()?.logged_in),
        "Codex" => {
            for bytes in [stdout, stderr] {
                let text = plain(bytes).to_ascii_lowercase();
                if text.contains("not logged in") {
                    return Some(false);
                }
                if ok && text.trim_start().starts_with("logged in") {
                    return Some(true);
                }
            }
            None
        }
        "OpenCode" if ok => plain(stdout)
            .split_whitespace()
            .collect::<Vec<_>>()
            .windows(2)
            .find_map(|p| {
                p[1].starts_with("credential")
                    .then(|| p[0].parse::<usize>().ok())
                    .flatten()
                    .map(|n| n > 0)
            }),
        _ => None,
    }
}
async fn check(m: Method, args: &[String], home: &Path) -> Option<bool> {
    let user = std::env::home_dir()?;
    let env_set = |key| std::env::var(key).is_ok_and(|s| !s.trim().is_empty());
    if m.name == "Copilot" {
        if ["COPILOT_GITHUB_TOKEN", "GH_TOKEN", "GITHUB_TOKEN"]
            .into_iter()
            .any(env_set)
        {
            return Some(true);
        }
        return None;
    }
    if m.name == "Gemini" {
        if env_set("GEMINI_API_KEY") || env_set("GOOGLE_API_KEY") {
            return Some(true);
        }
        return user.join(".gemini/oauth_creds.json").try_exists().ok();
    }
    let mut cmd = tokio::process::Command::from(command(args, m, home).ok()?);
    if let Ok(Ok(out)) = timeout(
        Duration::from_secs(8),
        cmd.args(m.check)
            .kill_on_drop(true)
            .stdin(Stdio::null())
            .output(),
    )
    .await
    {
        if let Some(value) = parse(m.name, out.status.success(), &out.stdout, &out.stderr) {
            return Some(value);
        }
    }
    if m.name == "OpenCode"
        && [".local/share/opencode/auth.json", ".opencode/auth.json"]
            .iter()
            .any(|p| user.join(p).is_file())
    {
        return Some(true);
    }
    None
}
fn label(name: &str, state: Option<bool>) -> &'static str {
    match state {
        Some(true) if name == "Copilot" => "Token found · Subscription not checked",
        Some(true) => "Ready",
        Some(false) => "Needs sign-in",
        None if name == "Copilot" => "Couldn’t check · No GitHub token found in the environment",
        None => "Couldn’t check · The CLI timed out or returned no recognized sign-in status",
    }
}

async fn start_server(s: &DashboardState, name: &str) -> Result<Json<Flow>, StatusCode> {
    if !matches!(name, "Ollama" | "LM Studio") {
        return Err(StatusCode::BAD_REQUEST);
    }
    let args = program(&Search::for_home(&s.kernel.config().home), name).ok_or(StatusCode::NOT_FOUND)?;
    let mut cmd = tokio::process::Command::new(&args[0]);
    cmd.args(&args[1..])
        .env(crate::native::AGENT_MARKER, "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    cmd.creation_flags(0x08000000);
    if name == "Ollama" {
        cmd.arg("serve");
    } else {
        cmd.args(["server", "start"]);
    }
    let mut child = cmd.spawn().map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    tokio::spawn(async move {
        let _ = child.wait().await;
    });
    s.companion.auth().invalidate();
    Ok(Json(Flow {
        message: format!("Starting {name}…"),
        ..Default::default()
    }))
}
/// LM Studio's server port, read from its own config without running `lms`.
fn lms_port(home: &Path) -> u16 {
    std::fs::read(home.join(".lmstudio/.internal/http-server-config.json"))
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .and_then(|v| v["port"].as_u64())
        .and_then(|p| u16::try_from(p).ok())
        .filter(|&p| p != 0)
        .unwrap_or(1234)
}
/// Counts model folders holding a GGUF file or MLX weights, without waking LM Studio.
fn lms_models(root: &Path) -> Option<usize> {
    if !root.is_dir() {
        return None;
    }
    let mut models = std::collections::HashSet::new();
    for entry in walkdir::WalkDir::new(root)
        .max_depth(4)
        .into_iter()
        .take(20_000)
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_file())
    {
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        let parent = entry.path().parent().unwrap_or(root);
        if (name.ends_with(".gguf") && !name.starts_with("mmproj"))
            || (name.ends_with(".safetensors") && parent.join("config.json").is_file())
        {
            models.insert(parent.to_path_buf());
        }
    }
    Some(models.len())
}
fn local_label(running: Option<bool>, models: Option<usize>) -> &'static str {
    match (running, models) {
        (Some(false), Some(0)) => "Installed, server not running · No model downloaded",
        (Some(false), _) => "Installed, server not running",
        (_, Some(0)) => "No model downloaded",
        (Some(true), Some(_)) => "Works on this computer, no sign-in needed",
        _ => "Couldn’t check · Server or model list did not respond",
    }
}
/// Detection stays passive: it never runs `lms` or `ollama`, which could start a service.
async fn local_status(name: &str) -> &'static str {
    let lms = name == "LM Studio";
    let home = std::env::home_dir().unwrap_or_default();
    let url = if lms {
        format!("http://127.0.0.1:{}/v1/models", lms_port(&home))
    } else {
        "http://127.0.0.1:11434/api/tags".into()
    };
    let files = lms
        .then(|| tokio::task::spawn_blocking(move || lms_models(&home.join(".lmstudio/models"))));
    let (running, listed) = local_probe(&url, if lms { "data" } else { "models" }).await;
    let models = match files {
        // The server may list only loaded models, so the files on disk decide.
        Some(task) => match (timeout(Duration::from_secs(3), task).await, listed) {
            (_, Some(n)) if n > 0 => Some(n),
            (Ok(Ok(found)), _) => found,
            _ => listed,
        },
        None => listed,
    };
    local_label(running, models)
}
async fn local_probe(url: &str, key: &str) -> (Option<bool>, Option<usize>) {
    let Ok(client) = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        // A refused loopback connect can take about 2s on Windows. The shorter connect
        // timeout makes that surface as a connect error (not running) before the total
        // timeout, which would otherwise report "Couldn't check".
        .connect_timeout(Duration::from_secs(1))
        .timeout(Duration::from_secs(2))
        .build()
    else {
        return (None, None);
    };
    match client.get(url).send().await {
        Ok(response) => (
            Some(true),
            response
                .json::<Value>()
                .await
                .ok()
                .and_then(|v| v[key].as_array().map(Vec::len)),
        ),
        // A failed or timed out connect means nothing is listening.
        Err(e) if e.is_connect() => (Some(false), None),
        _ => (None, None),
    }
}
pub(crate) async fn list(State(s): State<DashboardState>) -> Json<Value> {
    let mut cache = s.companion.auth().cache.lock();
    if let Some((time, result)) = &*cache {
        if time.elapsed().as_secs() < 60 {
            return Json(result.clone());
        }
    }
    let stamp = Instant::now();
    let initial = serde_json::json!({"checking":true});
    *cache = Some((stamp, initial.clone()));
    drop(cache);
    tokio::spawn(async move {
        let mut tasks = tokio::task::JoinSet::new();
        // Scan the Windows program roots once for all concurrent checks.
        let home_for_scan = s.kernel.config().home.clone();
        let scan = tokio::task::spawn_blocking(move || {
            let search = Search::for_home(&home_for_scan);
            let mut programs = std::collections::HashMap::new();
            for name in METHODS
                .iter()
                .map(|m| m.name)
                .chain(["Ollama", "LM Studio"])
            {
                if let Some(args) = program(&search, name) {
                    programs.insert(name, args);
                }
            }
            programs
        });
        if let Ok(Ok(mut programs)) = timeout(Duration::from_secs(6), scan).await {
            for m in METHODS {
                if let Some(args) = programs.remove(m.name) {
                    let home = s.kernel.config().home.clone();
                    tasks.spawn(
                        async move { (m.name, label(m.name, check(m, &args, &home).await)) },
                    );
                }
            }
            for name in programs.into_keys() {
                tasks.spawn(async move { (name, local_status(name).await) });
            }
        }
        while let Some(result) = tasks.join_next().await {
            if let Ok((name, label)) = result {
                if let Some((_, value)) = s
                    .companion
                    .auth()
                    .cache
                    .lock()
                    .as_mut()
                    .filter(|(t, _)| *t == stamp)
                {
                    value[name] = label.into();
                }
            }
        }
        if let Some((_, v)) = s
            .companion
            .auth()
            .cache
            .lock()
            .as_mut()
            .filter(|(t, _)| *t == stamp)
        {
            v["checking"] = false.into();
        }
    });
    Json(initial)
}
pub(crate) async fn status(State(s): State<DashboardState>) -> Json<Flow> {
    let mut flow = s.companion.auth().flow.lock().clone();
    if !flow.running && flow.changed.is_some_and(|t| t.elapsed().as_secs() > 300) {
        flow.message.clear();
    }
    Json(flow)
}
pub(crate) async fn start(
    State(s): State<DashboardState>,
    Json(input): Json<Value>,
) -> Result<Json<Flow>, StatusCode> {
    if input["server"] == true {
        return start_server(&s, input["agent"].as_str().unwrap_or("")).await;
    }
    let m = METHODS
        .into_iter()
        .find(|m| {
            input["agent"] == m.name
                || (m.name == "Antigravity"
                    && input["agent"]
                        .as_str()
                        .is_some_and(|a| a.eq_ignore_ascii_case("agy")))
        })
        .ok_or(StatusCode::BAD_REQUEST)?;
    let args = program(&Search::for_home(&s.kernel.config().home), m.name).ok_or(StatusCode::NOT_FOUND)?;
    let provider = match input.get("provider").and_then(Value::as_str) {
        None | Some("OpenAI") => "OpenAI",
        Some("GitHub Copilot") => "GitHub Copilot",
        _ => return Err(StatusCode::BAD_REQUEST),
    };
    let hub = s.companion.clone();
    Ok(Json(
        hub.auth()
            .replace(m.name, async move {
                let result = login(&s, m, args, provider).await;
                s.companion.auth().invalidate();
                result
            })
            .await,
    ))
}

#[derive(Default)]
pub(super) struct Auth {
    cache: parking_lot::Mutex<Option<(Instant, Value)>>,
    flow: std::sync::Arc<parking_lot::Mutex<Flow>>,
    task: tokio::sync::Mutex<Option<tokio::task::JoinHandle<()>>>,
}

struct Completion {
    flow: std::sync::Arc<parking_lot::Mutex<Flow>>,
    agent: &'static str,
    result: &'static str,
}

impl Drop for Completion {
    fn drop(&mut self) {
        *self.flow.lock() = Flow {
            running: false,
            message: format!("{} · {}", self.agent, self.result),
            changed: Some(Instant::now()),
        };
    }
}

impl Auth {
    pub(super) fn invalidate(&self) {
        self.cache.lock().take();
    }
    async fn replace(
        &self,
        agent: &'static str,
        login: impl std::future::Future<Output = io::Result<()>> + Send + 'static,
    ) -> Flow {
        let mut task = self.task.lock().await;
        // Join before publishing the next flow so cleanup and status writes cannot race.
        if let Some(previous) = task.as_mut() {
            previous.abort();
            let _ = previous.await;
        }
        let initial = Flow {
            running: true,
            message: format!("Signing in to {agent}…"),
            changed: None,
        };
        *self.flow.lock() = initial.clone();
        let mut completion = Completion {
            flow: self.flow.clone(),
            agent,
            result: "Sign-in stopped before it finished. Click Sign in to try again.",
        };
        *task = Some(tokio::spawn(async move {
            completion.result = match timeout(LOGIN_TIMEOUT, login).await {
                Ok(Ok(())) => "Signed in",
                Ok(Err(_)) => "Sign-in stopped before it finished. Click Sign in to try again.",
                Err(_) => "Sign-in timed out after 15 minutes. Click Sign in to try again.",
            };
            drop(completion);
        }));
        initial
    }
}

/// Naming the provider and method skips OpenCode's menus.
fn opencode_choice(provider: &str) -> [&'static str; 4] {
    let (id, method) = if provider == "GitHub Copilot" {
        ("github-copilot", "Login with GitHub Copilot")
    } else {
        ("openai", "ChatGPT Pro/Plus (browser)")
    };
    ["-p", id, "-m", method]
}
/// Codex, Claude and Gemini open their own sign-in page; OpenCode only prints it.
/// Opening it for the others too gives the user two tabs.
fn panel_opens(agent: &str) -> bool {
    agent == "OpenCode"
}
fn url(text: &str) -> Option<reqwest::Url> {
    text.split_whitespace().find_map(|word| {
        let (_, tail) = word.split_once("https://")?;
        let u = reqwest::Url::parse(&format!(
            "https://{}",
            tail.trim_end_matches(['.', ')', '>', '"'])
        ))
        .ok()?;
        let host = u.domain()?;
        let trusted = [
            "openai.com",
            "chatgpt.com",
            "anthropic.com",
            "claude.ai",
            "google.com",
            "github.com",
            "opencode.ai",
            "microsoft.com",
            "githubcopilot.com",
        ]
        .iter()
        .any(|d| host == *d || host.ends_with(&format!(".{d}")));
        (trusted
            && u.username().is_empty()
            && u.password().is_none()
            && u.fragment().is_none()
            && u.path() != "/"
            && !u.query_pairs().any(|(k, _)| {
                // OpenAI's link has "id_token_add_organizations", which is only a flag.
                let k = k.to_lowercase();
                k == "token" || k.ends_with("_token")
            }))
        .then_some(u)
    })
}
fn device_code(text: &str) -> Option<&str> {
    let mut pending = false;
    for line in text.lines().filter(|line| !line.trim().is_empty()) {
        let lower = line.to_ascii_lowercase();
        let label = [
            "device code",
            "user code",
            "one-time code",
            "enter the code",
            "enter this code",
            "enter code",
            "verification code",
            "confirmation code",
        ]
        .iter()
        .find_map(|key| lower.find(key).map(|i| i + key.len()));
        if pending || label.is_some() {
            let value = line[label.unwrap_or(0)..]
                .trim_start_matches([' ', ':', '│', '·'])
                .trim();
            pending = value.is_empty();
            let Some(code) = value.split_whitespace().next() else {
                continue;
            };
            let code = code.trim_end_matches('.');
            if (code.len() == 9
                && code.as_bytes()[4] == b'-'
                && code
                    .bytes()
                    .enumerate()
                    .all(|(i, c)| i == 4 || c.is_ascii_uppercase() || c.is_ascii_digit()))
                || ((6..=8).contains(&code.len()) && code.bytes().all(|c| c.is_ascii_digit()))
            {
                return Some(code);
            }
        }
    }
    None
}
pub(super) fn browse(u: reqwest::Url) {
    #[cfg(windows)]
    {
        use std::ptr::null;
        use windows_sys::Win32::UI::Shell::ShellExecuteW;
        let wide: Vec<u16> = u.as_str().encode_utf16().chain([0]).collect();
        unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                null(),
                wide.as_ptr(),
                null(),
                null(),
                1,
            );
        }
    }
    #[cfg(unix)]
    {
        let _ = Command::new(if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        })
        .env(crate::native::AGENT_MARKER, "1")
        .arg(u.as_str())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    }
}
fn drain(mut reader: impl Read + Send + 'static, tx: mpsc::Sender<Vec<u8>>) {
    std::thread::spawn(move || {
        let mut buf = [0; 4096];
        while let Ok(n) = reader.read(&mut buf) {
            if n == 0 || tx.blocking_send(buf[..n].to_vec()).is_err() {
                break;
            }
        }
    });
}
fn gemini_selection(text: &str) -> Option<u8> {
    if !text.contains("How would you like") && !text.contains("Select Auth Method") {
        return None;
    }
    let (prefix, _) = text
        .split_once("Sign in with Google")
        .or_else(|| text.split_once("Login with Google"))?;
    // Gemini's numbered radio buttons select immediately, regardless of focus.
    // Older unnumbered menus default to Google.
    Some(
        prefix
            .trim_end()
            .strip_suffix('.')
            .and_then(|s| s.as_bytes().last().copied())
            .filter(|n| matches!(n, b'1'..=b'9'))
            .unwrap_or(b'\r'),
    )
}
fn gemini_consent(text: &str) -> bool {
    text.contains("Do you want to continue")
        && (text.contains("Opening authentication page") || text.contains("1. Yes"))
}

#[cfg(not(windows))]
struct Child(std::process::Child);
#[cfg(not(windows))]
impl Running for Child {
    fn exited(&mut self) -> Option<bool> {
        match self.0.try_wait() {
            Ok(status) => status.map(|s| s.success()),
            Err(_) => Some(false),
        }
    }
}
#[cfg(not(windows))]
impl Drop for Child {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            // The CLI launcher can leave a second Node process attached to the PTY.
            unsafe {
                libc::kill(-(self.0.id() as i32), libc::SIGKILL);
            }
        }
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
fn spawn(
    cmd: Command,
    interactive: bool,
    tx: mpsc::Sender<Vec<u8>>,
) -> io::Result<(Box<dyn Running>, Box<dyn Write + Send>)> {
    #[cfg(windows)]
    {
        let _ = interactive;
        let (child, reader, writer) = conpty::open(&cmd)?;
        drain(reader, tx);
        return Ok((Box::new(child), Box::new(writer)));
    }
    #[cfg(not(windows))]
    let mut cmd = cmd;
    #[cfg(unix)]
    if interactive {
        use std::{fs::File, os::fd::FromRawFd};

        let (mut master, mut slave) = (-1, -1);
        // A zero-sized terminal can hide Gemini's auth menu.
        let size = libc::winsize {
            ws_row: 40,
            ws_col: 2000, // keep long sign-in links on one line
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        // Each descriptor returned by openpty is owned by exactly one File.
        let (reader, terminal) = unsafe {
            if libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &size,
            ) != 0
            {
                return Err(io::Error::last_os_error());
            }
            (File::from_raw_fd(master), File::from_raw_fd(slave))
        };
        use std::os::unix::process::CommandExt;
        let drain_reader = reader.try_clone()?;
        let child = cmd
            .process_group(0)
            .stdin(terminal.try_clone()?)
            .stdout(terminal.try_clone()?)
            .stderr(terminal)
            .spawn()?;
        drain(drain_reader, tx);
        return Ok((Box::new(Child(child)), Box::new(reader)));
    }
    #[cfg(not(windows))]
    {
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        drain(child.stdout.take().unwrap(), tx.clone());
        drain(child.stderr.take().unwrap(), tx);
        let writer = child.stdin.take().unwrap();
        Ok((Box::new(Child(child)), Box::new(writer)))
    }
}
async fn login(s: &DashboardState, m: Method, args: Vec<String>, provider: &str) -> io::Result<()> {
    let home = s.kernel.config().home.clone();
    let mut cmd = command(&args, m, &home)?;
    cmd.args(m.login);
    if m.name == "OpenCode" {
        cmd.args(opencode_choice(provider));
    }
    let (tx, mut rx) = mpsc::channel(32);
    // Only an account that appears during this run counts as this run's success.
    let before = if m.check == ["models"] {
        None
    } else {
        check(m, &args, &home).await
    };
    let (mut child, mut writer) = spawn(cmd, matches!(m.name, "Gemini" | "OpenCode"), tx)?;
    let mut output = Vec::new();
    let mut processed = 0usize;
    let (mut opened, mut shown, mut requested, mut selected, mut confirmed) =
        (false, false, false, false, false);
    let mut shutdown = s.companion.subscribe_shutdown();
    let mut poll = tokio::time::interval(Duration::from_secs(2));
    let mut ticks = 0u32;
    poll.tick().await;
    let mut unread: Option<Instant> = None;
    loop {
        tokio::select! {
            _ = shutdown.changed() => return Err(io::Error::other("shutdown")),
            _ = poll.tick() => {
                // The CLI owns the callback listener, so it runs until it exits by itself.
                if let Some(ok) = child.exited() {
                    return if ok && check(m, &args, &home).await != Some(false) {
                        Ok(())
                    } else {
                        Err(io::Error::other("sign-in program stopped"))
                    };
                }
                // Gemini stays open after saving the account, as some CLIs may. Asking
                // the CLI about accounts costs a process, so do that less often.
                ticks += 1;
                if ticks % 5 == 0 && before != Some(true) && check(m, &args, &home).await == Some(true) {
                    sleep(Duration::from_secs(10)).await;
                    return Ok(());
                }
            }
            Some(chunk) = rx.recv() => {
                output.extend(chunk);
                if output.len() > 32768 {
                    output.drain(..16384);
                    processed = processed.saturating_sub(16384);
                }
                // A spinner never goes quiet, so read it anyway after a moment.
                if unread.get_or_insert_with(Instant::now).elapsed() < Duration::from_millis(1500) {
                    continue;
                }
            }
            _ = sleep(Duration::from_millis(350)), if output.len() > processed => {}
        }
        if output.len() <= processed {
            continue;
        }
        processed = output.len();
        unread = None;
        let text = plain(&output);
        // With an auth type already saved, Gemini skips its menu and asks for consent first.
        if m.name == "Gemini" && !confirmed && gemini_consent(&text) {
            writer.write_all(b"\r")?;
            confirmed = true;
        } else if m.name == "Gemini" && !selected {
            if let Some(key) = gemini_selection(&text) {
                writer.write_all(&[key])?;
                selected = true;
            } else if !requested && text.contains("Type your message") {
                writer.write_all(b"/auth\r")?;
                requested = true;
            }
        }
        // Copilot asks one more question; GitHub.com is already highlighted.
        if m.name == "OpenCode" && !selected && text.contains("deployment type") {
            writer.write_all(b"\r")?;
            selected = true;
        }
        if !opened {
            if let Some(u) = url(&text) {
                opened = true;
                if panel_opens(m.name) {
                    tokio::task::spawn_blocking(move || browse(u));
                }
                if !shown {
                    *s.companion.auth().flow.lock() = Flow {
                        running: true,
                        message: waiting(m.name),
                        changed: Some(Instant::now()),
                    };
                }
            }
        }
        if !shown {
            if let Some(code) = device_code(&text) {
                shown = true;
                *s.companion.auth().flow.lock() = Flow {
                    running: true,
                    message: format!("{} code {code}. {}", m.name, waiting(m.name)),
                    changed: Some(Instant::now()),
                };
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    async fn assert_replacement(agent: &'static str) {
        let auth = Auth::default();
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        auth.replace("Gemini", async move {
            let _ = rx.await;
            Ok(())
        })
        .await;
        let next = auth.replace(agent, std::future::pending()).await;
        assert!(tx.is_closed());
        assert!(next.running);
        assert_eq!(auth.flow.lock().message, format!("Signing in to {agent}…"));
        auth.task.lock().await.take().unwrap().abort();
    }

    #[tokio::test]
    async fn replaces_running_login() {
        assert_replacement("Gemini").await;
    }

    #[tokio::test]
    async fn switches_agents_while_running() {
        assert_replacement("Claude").await;
    }

    #[tokio::test]
    async fn panic_clears_running() {
        let auth = Auth::default();
        auth.replace("Gemini", async { panic!("login failed") })
            .await;
        assert!(auth
            .task
            .lock()
            .await
            .take()
            .unwrap()
            .await
            .unwrap_err()
            .is_panic());
        assert!(!auth.flow.lock().running);
    }

    #[test]
    fn gemini_auth_menu() {
        let title = "How would you like to authenticate for this project?";
        assert_eq!(
            gemini_selection(&format!(
                "{title}\n  1. Sign in with Google\n● 2. Vertex AI"
            )),
            Some(b'1')
        );
        assert_eq!(
            gemini_selection(&format!(
                "{title}\n● 1. Vertex AI\n  2. Sign in with Google"
            )),
            Some(b'2')
        );
        assert_eq!(
            gemini_selection("Select Auth Method\nLogin with Google"),
            Some(b'\r')
        );
        assert_eq!(gemini_selection("Sign in with Google"), None);
        assert_eq!(gemini_selection(title), None);
    }
    #[test]
    fn gemini_consent_prompt() {
        let prompt = concat!(
            "Opening authentication page in your browser.\n",
            "Do you want to continue?\n",
            "● 1. Yes\n",
            "  2. No\n",
            "Enter to select"
        );
        assert!(gemini_consent(prompt));
        assert!(gemini_consent(
            "Do you want to continue?\n● 1. Yes\n  2. No"
        ));
        assert!(gemini_consent(
            "Opening authentication page in your browser.\nDo you want to continue?"
        ));
        let menu = concat!(
            "How would you like to authenticate for this project?\n",
            "● 1. Sign in with Google\n",
            "  2. Vertex AI"
        );
        assert!(!gemini_consent(menu));
        assert!(!gemini_consent("Do you want to continue?"));
        assert!(!gemini_consent("Opening authentication page"));
        assert!(!gemini_consent("1. Yes"));
        assert!(!gemini_consent("Do you want to continue?\n  1. No"));
        assert!(!gemini_consent(""));
    }
    #[test]
    fn official_login_commands() {
        let login = |name: &str| {
            METHODS
                .iter()
                .find(|m| m.name == name)
                .map(|m| m.login.join(" "))
        };
        for (name, expected) in [
            ("Codex", "login"),
            ("Claude", "auth login"),
            ("OpenCode", "auth login"),
            ("Gemini", "--skip-trust"),
        ] {
            assert_eq!(login(name).as_deref(), Some(expected))
        }
        assert_eq!(login("Other"), None);
    }
    #[test]
    fn status_output() {
        assert_eq!(
            parse("Codex", true, b"", b"Logged in using ChatGPT"),
            Some(true)
        );
        assert_eq!(parse("Codex", false, b"Logged in", b""), None);
        assert_eq!(parse("Codex", false, b"", b"Not logged in"), Some(false));
        for value in [true, false] {
            let json = format!(r#"{{"loggedIn":{value},"other":"ignored"}}"#);
            assert_eq!(parse("Claude", value, json.as_bytes(), b""), Some(value));
        }
        assert_eq!(parse("Claude", true, b"{}", b""), None);
        assert_eq!(parse("OpenCode", true, b"0 credentials", b""), Some(false));
        assert_eq!(parse("OpenCode", true, b"1 credential", b""), Some(true));
        assert_eq!(parse("OpenCode", false, b"1 credential", b""), None);
    }
    #[test]
    fn sign_in_and_status_commands_are_marked() {
        let home = tempfile::tempdir().unwrap();
        for method in METHODS {
            let cmd = command(&["agent".into()], method, home.path()).unwrap();
            assert!(cmd
                .get_envs()
                .any(|(key, value)| key == crate::native::AGENT_MARKER
                    && value == Some("1".as_ref())));
        }
    }
    #[test]
    fn opencode_auth_uses_launch_database() {
        let home = tempfile::tempdir().unwrap();
        if std::env::var_os("OPENCODE_DB").is_none() {
            let cmd = command(&["opencode".into()], METHODS[3], home.path()).unwrap();
            assert!(cmd.get_envs().any(|(key, value)| key == "OPENCODE_DB"
                && value == Some(home.path().join("opencode").join("opencode.db").as_os_str())));
        }
    }
    #[test]
    fn one_sign_in_page_per_click() {
        assert!(panel_opens("OpenCode"));
        for name in ["Codex", "Claude", "Gemini"] {
            assert!(!panel_opens(name));
        }
    }
    #[test]
    fn opencode_skips_menus() {
        assert_eq!(opencode_choice("OpenAI")[1], "openai");
        assert_eq!(opencode_choice("GitHub Copilot")[1], "github-copilot");
        assert_eq!(
            device_code("Go to: https://github.com/login/device\n|  Enter code: ABCD-1234"),
            Some("ABCD-1234")
        );
    }
    #[test]
    fn terminal_codes_do_not_glue_words_together() {
        let text = plain(b"\x1b]0;title\x07Go to: https://auth.openai.com/oauth/authorize?a=1\x1b[5;1HWaiting\x1b[2Cnow");
        assert_eq!(url(&text).unwrap().query(), Some("a=1"));
        assert!(text.contains("Waiting now"));
    }
    #[test]
    fn opencode_openai_link_is_accepted() {
        let link = "https://auth.openai.com/oauth/authorize?response_type=code&client_id=app_X&redirect_uri=http%3A%2F%2Flocalhost%3A1455%2Fauth%2Fcallback&scope=openid+profile+email+offline_access&code_challenge=abc&code_challenge_method=S256&id_token_add_organizations=true&codex_cli_simplified_flow=true&state=xyz&originator=opencode";
        let text = format!("\u{25cf}  Go to: {link}\r\n\u{2502}\r\n");
        assert_eq!(url(&text).unwrap().as_str(), link);
        assert!(url("https://auth.openai.com/x?id_token=abc").is_none());
    }
    #[test]
    fn a_running_login_is_told_apart_from_a_finished_one() {
        #[cfg(unix)]
        let cases: [(&str, &[&str], Option<bool>); 3] = [
            ("sleep", &["30"], None),
            ("true", &[], Some(true)),
            ("false", &[], Some(false)),
        ];
        #[cfg(windows)]
        let cases: [(&str, &[&str], Option<bool>); 3] = [
            ("ping.exe", &["-n", "31", "127.0.0.1"], None),
            ("where.exe", &["cmd.exe"], Some(true)),
            (
                "where.exe",
                &["nonexistent-osminiai-login-test-binary-xyz"],
                Some(false),
            ),
        ];
        for (program, args, expected) in cases {
            let (tx, _rx) = mpsc::channel(1);
            let mut cmd = Command::new(program);
            cmd.args(args);
            let (mut child, _writer) = spawn(cmd, false, tx).unwrap();
            let got = if expected.is_none() {
                std::thread::sleep(Duration::from_millis(200));
                child.exited()
            } else {
                let mut status = None;
                for _ in 0..40 {
                    if let Some(done) = child.exited() {
                        status = Some(done);
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
                status
            };
            assert_eq!(got, expected, "{program} {args:?}");
        }
        assert!(LOGIN_TIMEOUT >= Duration::from_secs(600));
    }
    #[test]
    fn login_output() {
        let sample = "Open https://auth.openai.com/device\nDevice code: TEST-1234";
        assert_eq!(url(sample).unwrap().path(), "/device");
        assert_eq!(device_code(sample), Some("TEST-1234"));
        assert!(device_code("Token: TEST-1234").is_none());
        assert_eq!(
            device_code("Enter this code:\n\nTEST-1234"),
            Some("TEST-1234")
        );
        assert_eq!(device_code("Verification code: 123456"), Some("123456"));
        assert!(device_code("Device code: token TEST-1234").is_none());
        assert!(url("https://openai.com.example.org/login").is_none());
        assert!(url("https://github.com/login?access_token=example").is_none());
    }
}
#[test]
fn agent_checks() {
    for (name, message) in [
        (
            "Antigravity",
            "Error: Please sign in to view available models",
        ),
        ("Grok", "You are not authenticated."),
    ] {
        assert_eq!(parse(name, false, b"", message.as_bytes()), Some(false));
        assert_eq!(parse(name, true, b"models", b""), Some(true));
        assert_eq!(parse(name, false, b"", b"timeout"), None);
    }
    assert!(label("Copilot", None).contains("Couldn’t check"));
    assert!(local_label(Some(false), None).contains("not running"));
    assert!(local_label(Some(true), Some(0)).contains("No model"));
    assert!(local_label(Some(true), Some(1)).contains("no sign-in"));
}
#[tokio::test]
async fn local_probe_closed_port_is_not_running() {
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let url = format!("http://127.0.0.1:{port}/v1/models");
    let started = Instant::now();
    assert_eq!(local_probe(&url, "data").await, (Some(false), None));
    assert!(started.elapsed() < Duration::from_secs(2));
    assert_eq!(
        local_label(Some(false), None),
        "Installed, server not running"
    );
}
#[test]
fn lm_studio_detection_reads_files() {
    let home = tempfile::tempdir().unwrap();
    assert_eq!(lms_port(home.path()), 1234);
    let internal = home.path().join(".lmstudio/.internal");
    std::fs::create_dir_all(&internal).unwrap();
    std::fs::write(internal.join("http-server-config.json"), r#"{"port":4321}"#).unwrap();
    assert_eq!(lms_port(home.path()), 4321);
    let models = home.path().join(".lmstudio/models");
    assert_eq!(lms_models(&models), None);
    let gguf = models.join("lmstudio-community/Qwen-GGUF");
    let mlx = models.join("mlx-community/Llama-4bit");
    std::fs::create_dir_all(&gguf).unwrap();
    std::fs::create_dir_all(&mlx).unwrap();
    assert_eq!(lms_models(&models), Some(0));
    std::fs::write(gguf.join("mmproj-model.gguf"), "").unwrap();
    std::fs::write(mlx.join("model.safetensors"), "").unwrap();
    assert_eq!(lms_models(&models), Some(0));
    std::fs::write(gguf.join("qwen-Q4_K_M.gguf"), "").unwrap();
    std::fs::write(mlx.join("config.json"), "{}").unwrap();
    assert_eq!(lms_models(&models), Some(2));
    assert_eq!(
        TOOLS
            .iter()
            .filter(|(name, _, _)| matches!(*name, "Antigravity" | "Agy"))
            .count(),
        1
    );
}
