//! Local process rules and durable Team notifications. Raw arguments and environment
//! values stay in the snapshot and are never serialized.
use crate::{companion::team::Team, host, OsMiniError, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    time::Duration,
};
mod snapshot;
use snapshot::snapshot;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WatchdogConfig {
    pub enabled: bool,
    pub auto_stop: bool,
    pub interval_secs: u64,
    pub cooldown_secs: u64,
    pub rules: Vec<WatchdogRule>,
    pub bot_mappings: Vec<BotMapping>,
}
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WatchdogRule {
    pub id: String,
    pub process_names: Vec<String>,
    pub required_cmdline_any: Vec<String>,
    pub exclude_exe_any: Vec<String>,
    pub exclude_cmdline_any: Vec<String>,
    pub require_bot_parent: bool,
    pub ignore_direct_parents: Vec<String>,
    pub fix_hint: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BotMapping {
    #[serde(alias = "prefix")]
    pub pattern: String,
    pub bot: String,
}

impl Default for WatchdogConfig {
    fn default() -> Self {
        let words = |s: &str| s.split_whitespace().map(String::from).collect();
        let mut bot_mappings = vec![];
        for (bot, keys) in [
            ("VFX & 3D", "vfx- vfx_"),
            ("QA", "qa- qa_"),
            ("Mechanics", "md- md_ mech- mechanics-"),
            ("Art", "ad- ad_ art-"),
            ("Gamemaker", "gm- gm_ gamemaker-"),
        ] {
            for pattern in keys.split_whitespace() {
                bot_mappings.push(BotMapping {
                    pattern: pattern.into(),
                    bot: bot.into(),
                })
            }
        }
        let browser = WatchdogRule {
            id: "non-osminibrowser-automation".into(),
            process_names: words("chrome.exe msedge.exe chrome chromium google-chrome msedge"),
            required_cmdline_any: words(
                "--headless --remote-debugging-port --remote-debugging-pipe playwright puppeteer ms-playwright"
            ),
            exclude_exe_any: words("osminibrowser headless_shell"),
            exclude_cmdline_any: words("osminibrowser"),
            require_bot_parent: true,
            ignore_direct_parents: words("explorer.exe"),
            fix_hint: "Use OSminiBrowser / the OSminiAI runner instead of launching Chrome/Edge directly.".into(),
        };
        Self {
            enabled: true,
            auto_stop: false,
            interval_secs: 12,
            cooldown_secs: 300,
            bot_mappings,
            rules: vec![browser],
        }
    }
}
fn read<T: serde::de::DeserializeOwned + Default>(path: &Path) -> Result<T> {
    match fs::read(path) {
        Ok(b) => Ok(serde_json::from_slice(&b)?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
        Err(e) => Err(e.into()),
    }
}
impl WatchdogConfig {
    pub fn load(home: &Path) -> Result<Self> {
        let mut c: Self = read(&home.join("watchdog.json"))?;
        c.interval_secs = c.interval_secs.clamp(5, 300);
        Ok(c)
    }
    pub fn save(&self, home: &Path) -> Result<()> {
        fs::create_dir_all(home)?;
        let mut c = self.clone();
        c.interval_secs = c.interval_secs.clamp(5, 300);
        host::save(&home.join("watchdog.json"), &c)
    }
}

#[derive(Default, Clone)]
pub struct ProcessInfo {
    pub pid: u32,
    pub ppid: u32,
    pub name: String,
    pub exe: Option<String>,
    pub cmdline: String,
    pub cwd: Option<String>,
    pub env: HashMap<String, String>,
}
impl ProcessInfo {
    fn runner(&self) -> bool {
        matches!(
            self.name.to_ascii_lowercase().as_str(),
            "python"
                | "python3"
                | "python.exe"
                | "pythonw.exe"
                | "node"
                | "node.exe"
                | "powershell"
                | "powershell.exe"
                | "pwsh"
                | "pwsh.exe"
                | "cmd.exe"
                | "bash"
                | "sh"
                | "bun"
                | "bun.exe"
                | "deno"
                | "deno.exe"
        )
    }
    fn managed(&self, self_pid: u32) -> bool {
        self.pid == self_pid
            || (self_pid != 0 && self.ppid == self_pid)
            || self.env.get("OSMINIAI_MANAGED").is_some_and(|v| v == "1")
            || matches!(
                self.name.to_ascii_lowercase().as_str(),
                "osminiai"
                    | "osminiai.exe"
                    | "osminiai-deskto"
                    | "osminiai-desktop"
                    | "osminiai-desktop.exe"
            )
    }
    fn command_text(&self) -> String {
        self.cmdline.trim_end_matches('\0').replace('\0', " ")
    }
    fn token(&self, key: &str) -> bool {
        let k = key.to_lowercase();
        !k.is_empty()
            && [
                self.command_text().as_str(),
                self.cwd.as_deref().unwrap_or_default(),
            ]
            .iter()
            .any(|s| {
                let s = s.to_lowercase();
                s.match_indices(&k).any(|(i, _)| {
                    !s[..i].ends_with(char::is_alphanumeric)
                        && (k.ends_with(['-', '_'])
                            || !s[i + k.len()..].starts_with(char::is_alphanumeric))
                })
            })
    }
}
const UNKNOWN: &str = "unknown bot";
fn attribute(chain: &[&ProcessInfo], cfg: &WatchdogConfig, bots: &[String]) -> String {
    for p in chain {
        for k in ["OSMINIAI_BOT", "OSMINIAI_AGENT"] {
            if let Some(b) = p
                .env
                .get(k)
                .map(|s| s.trim())
                .filter(|s| !s.is_empty() && s.len() <= 80 && !s.chars().any(char::is_control))
            {
                return b.into();
            }
        }
    }
    for p in chain {
        for m in &cfg.bot_mappings {
            if p.token(&m.pattern) {
                return m.bot.clone();
            }
        }
    }
    for p in chain {
        if let Some(b) = bots.iter().find(|b| p.token(b)) {
            return b.clone();
        }
    }
    UNKNOWN.into()
}
const MASK: &str = "[REDACTED]";

fn decoded(s: &str) -> String {
    let mut value = s.to_ascii_lowercase();
    for _ in 0..3 {
        if !value.contains('%') {
            break;
        }
        value = percent_encoding::percent_decode_str(&value)
            .decode_utf8_lossy()
            .to_ascii_lowercase();
    }
    value
}

fn sensitive(name: &str) -> bool {
    let key: String = decoded(name)
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .collect();
    [
        "token",
        "password",
        "passwd",
        "secret",
        "credential",
        "cookie",
        "auth",
        "session",
        "apikey",
        "signature",
        "bearer",
        "privatekey",
        "accesskey",
        "csrf",
        "jwt",
    ]
    .iter()
    .any(|k| key.contains(k))
        || key.ends_with("key")
        || matches!(
            key.as_str(),
            "pwd" | "pass" | "sig" | "code" | "sid" | "basic" | "user" | "u"
        )
}

fn opaque(s: &str) -> bool {
    let lower = decoded(s);
    [
        "sk-",
        "ghp_",
        "gho_",
        "ghs_",
        "github_pat_",
        "xoxb-",
        "xoxp-",
        "akia",
        "aiza",
    ]
    .iter()
    .any(|prefix| lower.contains(prefix))
        || lower
            .split("eyj")
            .skip(1)
            .any(|tail| tail.matches('.').count() >= 2)
        || s.split(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '_' | '-'))
            .any(|word| {
                word.len() >= 20
                    && word.bytes().any(|b| b.is_ascii_alphabetic())
                    && (word.bytes().any(|b| b.is_ascii_digit())
                        || word.bytes().any(|b| b.is_ascii_uppercase())
                            && word.bytes().any(|b| b.is_ascii_lowercase()))
            })
}

fn safe_url(url: &str) -> String {
    let (base, tail) = url.split_at(url.find(['?', '#']).unwrap_or(url.len()));
    let mut out = String::new();
    let mut path = base;
    if let Some((scheme, rest)) = base.split_once("://") {
        out.push_str(scheme);
        out.push_str("://");
        let (authority, suffix) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
        if let Some((_, host)) = authority.rsplit_once('@') {
            out.push_str(MASK);
            out.push('@');
            out.push_str(host);
        } else {
            out.push_str(authority);
        }
        path = suffix;
    }
    out.push_str(if opaque(path) { MASK } else { path });
    for part in tail.split_inclusive(['?', '#', '&', ';']) {
        let field = part.trim_end_matches(['?', '#', '&', ';']);
        if let Some((key, value)) = field.split_once('=') {
            out.push_str(key);
            out.push('=');
            let hide = sensitive(key)
                || opaque(value)
                || decoded(value).contains('@')
                || decoded(value)
                    .split_once('=')
                    .is_some_and(|(k, _)| sensitive(k));
            out.push_str(if hide { MASK } else { value });
        } else {
            out.push_str(if opaque(field) || sensitive(field) {
                MASK
            } else {
                field
            });
        }
        out.push_str(&part[field.len()..]);
    }
    out
}

// Keep quoted values together, including quotes after an equals sign.
fn arguments(line: &str) -> Vec<String> {
    if line.contains('\0') {
        return line.split_terminator('\0').map(str::to_owned).collect();
    }
    let mut args = Vec::new();
    let mut arg = String::new();
    let mut quote = None;
    for c in line.chars() {
        if quote == Some(c) && arg.chars().rev().take_while(|&ch| ch == '\\').count() % 2 == 0 {
            quote = None;
        } else if quote.is_none() && matches!(c, '"' | '\'') {
            quote = Some(c);
        } else if quote.is_none() && c.is_whitespace() {
            if !arg.is_empty() {
                args.push(std::mem::take(&mut arg));
            }
        } else {
            arg.push(c);
        }
    }
    if !arg.is_empty() {
        args.push(arg);
    }
    args
}

fn preview(p: &ProcessInfo) -> String {
    let mut out = p.name.clone();
    let mut pending = false;
    let mut header = false;
    for (i, arg) in arguments(&p.cmdline).iter().enumerate() {
        if i == 0
            && arg
                .rsplit(['/', '\\'])
                .next()
                .is_some_and(|s| s.eq_ignore_ascii_case(&p.name))
        {
            continue;
        }
        if header
            && !pending
            && !arg.starts_with('-')
            && !arg.starts_with("http://")
            && !arg.starts_with("https://")
            && arg != "about:blank"
        {
            continue;
        }
        if pending {
            if matches!(arg.as_str(), "=" | ":") {
                continue;
            }
            pending = matches!(arg.to_ascii_lowercase().as_str(), "bearer" | "basic");
            out.push(' ');
            out.push_str(MASK);
            continue;
        }
        out.push(' ');
        header = false;
        let (name, value) = arg
            .split_once('=')
            .map_or((arg.as_str(), None), |(k, v)| (k, Some(v)));
        let candidate = if arg.starts_with('-') {
            value.unwrap_or(arg)
        } else {
            arg
        };
        if candidate.split_once("://").is_some_and(|(scheme, _)| {
            !scheme.is_empty() && scheme.chars().all(|c| c.is_ascii_alphabetic())
        }) && (!arg.starts_with('-') || !sensitive(name))
        {
            out.push_str(&arg[..arg.len() - candidate.len()]);
            out.push_str(&safe_url(candidate));
        } else if matches!(
            name.to_ascii_lowercase().as_str(),
            "--header" | "-h" | "--extra-headers"
        ) && value.is_some()
        {
            out.push_str(name);
            out.push('=');
            out.push_str(MASK);
            header = true;
        } else if sensitive(name.split([':', ' ']).next().unwrap_or(name)) {
            let key = name.split([':', ' ']).next().unwrap_or(name);
            header = ["auth", "cookie"]
                .iter()
                .any(|s| key.to_ascii_lowercase().contains(s));
            if !opaque(key) {
                out.push_str(key);
            }
            pending = value.is_none_or(|v| v.is_empty() || v.eq_ignore_ascii_case("bearer"))
                && (name == key || name.ends_with(':'));
            if !pending {
                out.push(if value.is_some() { '=' } else { ' ' });
                out.push_str(MASK);
            }
        } else if opaque(arg)
            || decoded(arg).contains("bearer ")
            || (arg.contains(' ') && sensitive(arg))
        {
            out.push_str(MASK);
        } else {
            out.push_str(arg);
        }
    }
    out.chars().take(220).collect()
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Detection {
    pub bot: String,
    pub process: String,
    pub pid: u32,
    pub cmdline: String,
    pub rule_id: String,
    pub fix_hint: String,
    pub job_signature: String,
}
fn named(names: &[String], p: &ProcessInfo) -> bool {
    names.iter().any(|n| n.eq_ignore_ascii_case(&p.name))
}
fn contains(s: &str, patterns: &[String]) -> bool {
    patterns.iter().any(|x| s.contains(&x.to_lowercase()))
}

pub fn evaluate_snapshot(
    config: &WatchdogConfig,
    procs: &[ProcessInfo],
    self_pid: u32,
    known_bots: &[String],
) -> Vec<Detection> {
    let index: HashMap<_, _> = procs.iter().map(|p| (p.pid, p)).collect();
    let mut found = vec![];
    for p in procs {
        for r in &config.rules {
            if !named(&r.process_names, p) {
                continue;
            }
            let cmd = p.command_text().to_lowercase();
            if (!r.required_cmdline_any.is_empty() && !contains(&cmd, &r.required_cmdline_any))
                || contains(&cmd, &r.exclude_cmdline_any)
                || contains(&p.name.to_lowercase(), &r.exclude_exe_any)
                || contains(
                    &p.exe.as_deref().unwrap_or_default().to_lowercase(),
                    &r.exclude_exe_any,
                )
            {
                continue;
            }
            let mut chain = vec![p];
            let mut seen = HashSet::from([p.pid]);
            let mut parent = p.ppid;
            let mut managed = p.managed(self_pid);
            while let Some(&a) = index.get(&parent) {
                if parent == 0 || !seen.insert(parent) {
                    break;
                }
                managed |= a.managed(self_pid);
                if chain.len() < 9 {
                    chain.push(a)
                }
                parent = a.ppid;
            }
            let runner = chain[1..].iter().rev().find(|a| a.runner());
            if managed
                || chain
                    .get(1)
                    .is_some_and(|a| named(&r.ignore_direct_parents, a))
                || (r.require_bot_parent && runner.is_none())
            {
                continue;
            }
            let job_signature = runner.map(|a| a.pid.to_string()).unwrap_or_else(|| {
                use sha2::{Digest, Sha256};
                format!(
                    "{:x}",
                    Sha256::digest(
                        format!("{}\0{}", p.name, p.cwd.as_deref().unwrap_or_default())
                            .to_lowercase()
                    )
                )
            });
            found.push((
                seen.len(),
                Detection {
                    bot: attribute(&chain, config, known_bots),
                    process: p.name.clone(),
                    pid: p.pid,
                    cmdline: preview(p),
                    rule_id: r.id.clone(),
                    fix_hint: r.fix_hint.clone(),
                    job_signature,
                },
            ));
        }
    }
    // Process parents first so a helper cannot consume the browser's cooldown.
    found.sort_by_key(|(depth, _)| *depth);
    found.into_iter().map(|(_, d)| d).collect()
}

#[derive(Serialize, Deserialize)]
pub(crate) struct PingOutcome {
    pub team_post_id: String,
    pub message_id: Option<String>,
    pub wake_triggered: bool,
    pub wake_kind: String,
    pub wake_preview: String,
}
#[derive(Serialize, Deserialize)]
struct Alert {
    id: String,
    at: DateTime<Utc>,
    #[serde(flatten)]
    detection: Detection,
    #[serde(flatten)]
    ping: PingOutcome,
    wake_status: String,
    auto_stopped: bool,
    dismissed: bool,
    simulated: bool,
}
#[derive(Default, Serialize, Deserialize)]
struct WatchdogState {
    alerts: Vec<Alert>,
    last_scan_at: Option<DateTime<Utc>>,
    cooldowns: HashMap<String, i64>,
}
impl WatchdogState {
    fn admit(&mut self, d: &Detection, now: i64, seconds: u64) -> bool {
        self.cooldowns
            .retain(|_, at| now >= *at && (now.saturating_sub(*at) as u64) < seconds);
        let key = json!([d.rule_id, d.bot, d.job_signature]).to_string();
        if self.cooldowns.contains_key(&key) {
            return false;
        }
        self.cooldowns.insert(key, now);
        true
    }
    fn view(&self, c: &WatchdogConfig, bots: &[String]) -> Value {
        json!({
            "config": c,
            "alerts": self.alerts,
            "active_alerts_count": self.alerts.iter().filter(|a| !a.dismissed).count(),
            "last_scan_at": self.last_scan_at,
            "known_bots": bots
        })
    }
}
#[derive(Debug, Default, Deserialize, clap::Args)]
#[serde(deny_unknown_fields)]
pub struct Simulation {
    #[arg(long)]
    bot: Option<String>,
    #[arg(long)]
    process: Option<String>,
    #[arg(long, allow_hyphen_values = true)]
    cmdline: Option<String>,
    #[arg(long)]
    cwd: Option<String>,
}
impl Simulation {
    fn snapshot(self) -> Vec<ProcessInfo> {
        let mut p=ProcessInfo{pid:424242,ppid:424241,name:self.process.unwrap_or_else(||"chrome.exe".into()),cmdline:self.cmdline.unwrap_or_else(||r#""C:\Program Files\Google\Chrome\Application\chrome.exe" --headless=new --remote-debugging-port=9222"#.into()),cwd:Some(self.cwd.unwrap_or_else(||r"C:\AI\box_jobs\vfx-test-job".into())),..Default::default()};
        if let Some(b) = self.bot {
            p.env.insert("OSMINIAI_BOT".into(), b);
        }
        vec![
            p,
            ProcessInfo {
                pid: 424241,
                name: "python.exe".into(),
                ..Default::default()
            },
        ]
    }
}

#[derive(Debug, clap::Subcommand)]
pub enum Action {
    /// Show rules, registered bots and recent alerts
    Status,
    /// Send a simulated Team alert without launching or stopping a process
    Test(Simulation),
    /// Check running processes once
    Scan {
        #[arg(long, alias = "no-ping")]
        dry_run: bool,
    },
}
enum Operation {
    Command(Action),
    Update(Value),
    Dismiss(Option<String>),
    Poll,
}
fn lock(home: &Path) -> Result<fs::File> {
    fs::create_dir_all(home)?;
    let file = fs::File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .open(home.join("watchdog.lock"))?;
    file.lock()?;
    Ok(file)
}
fn execute(team: &Team, op: Operation) -> Result<Value> {
    let home = team.home();
    let path = home.join("watchdog-alerts.json");
    let dry = matches!(op, Operation::Command(Action::Scan { dry_run: true }));
    let status = matches!(op, Operation::Command(Action::Status));
    let _guard = if dry || status {
        None
    } else {
        Some(lock(home)?)
    };
    let mut c = WatchdogConfig::load(home)?;
    if matches!(op, Operation::Poll) {
        if !home.join("watchdog.json").exists() {
            c.save(home)?
        }
        if !c.enabled {
            return Ok(json!(c.interval_secs));
        }
    }
    let bots = team.watchdog_bots();
    let mut state: WatchdogState = if dry {
        WatchdogState::default()
    } else {
        read(&path)?
    };
    let poll = matches!(op, Operation::Poll);
    let simulation = match op {
        Operation::Update(patch) => {
            let mut v = serde_json::to_value(&c)?;
            for (k, x) in patch
                .as_object()
                .ok_or_else(|| OsMiniError::Invalid("Expected settings".into()))?
            {
                v[k] = x.clone()
            }
            c = serde_json::from_value(v)?;
            c.interval_secs = c.interval_secs.clamp(5, 300);
            c.save(home)?;
            return Ok(state.view(&c, &bots));
        }
        Operation::Dismiss(id) => {
            for a in &mut state.alerts {
                if id.as_ref().is_none_or(|i| i == &a.id) {
                    a.dismissed = true
                }
            }
            host::save(&path, &state)?;
            return Ok(state.view(&c, &bots));
        }
        Operation::Command(Action::Status) => return Ok(state.view(&c, &bots)),
        Operation::Command(Action::Test(s)) => Some(s),
        _ => None,
    };
    let simulated = simulation.is_some();
    let procs = simulation
        .map(Simulation::snapshot)
        .unwrap_or_else(|| snapshot(&c));
    let mut detections = evaluate_snapshot(
        &c,
        &procs,
        if simulated {
            u32::MAX
        } else {
            std::process::id()
        },
        &bots,
    );
    let store = crate::secrets::Store::load(home)?.with_tokens([team.token(), team.phone_token()]);
    for d in &mut detections {
        for field in [
            &mut d.bot,
            &mut d.cmdline,
            &mut d.process,
            &mut d.fix_hint,
            &mut d.rule_id,
        ] {
            *field = store
                .text(field)
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
        }
    }
    if dry {
        return Ok(json!({"detections":detections,"alerts":[]}));
    }
    let at = Utc::now();
    if !simulated {
        state.last_scan_at = Some(at)
    }
    let mut alerts = vec![];
    for d in &detections {
        if !simulated && !state.admit(d, at.timestamp(), c.cooldown_secs) {
            continue;
        }
        let targets = if c.auto_stop && !simulated {
            snapshot::tree(&procs, d.pid)
        } else {
            None
        };
        let label = if simulated { "Watchdog test" } else { "Bypass" };
        let text = format!(
            "{label} | {} | {} (PID {}) | {} | {} | {}",
            d.bot,
            d.process,
            d.pid,
            d.cmdline,
            at.to_rfc3339(),
            d.fix_hint
        );
        let ping = team
            .record_watchdog_alert(&d.bot, text)
            .map_err(|e| OsMiniError::Message(format!("Team alert failed ({e})")))?;
        let auto_stopped =
            targets.is_some_and(|tree| tree.into_iter().fold(true, |ok, t| t.stop() && ok));
        let alert = Alert {
            id: uuid::Uuid::new_v4().to_string(),
            at,
            detection: d.clone(),
            wake_status: if ping.wake_triggered {
                "queued"
            } else {
                "not_configured"
            }
            .into(),
            ping,
            auto_stopped,
            dismissed: false,
            simulated,
        };
        alerts.push(serde_json::to_value(&alert)?);
        state.alerts.insert(0, alert);
        state.alerts.truncate(25);
        host::save(&path, &state)?;
    }
    if alerts.is_empty() && !simulated {
        host::save(&path, &state)?
    }
    if poll {
        return Ok(json!(c.interval_secs));
    }
    Ok(json!({"detections":detections,"alerts":alerts}))
}

async fn work(team: Team, op: Operation) -> Result<Value> {
    tokio::task::spawn_blocking(move || execute(&team, op))
        .await
        .map_err(|e| OsMiniError::Message(e.to_string()))?
}
pub(crate) fn start(team: Team) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            let secs = match work(team.clone(), Operation::Poll).await {
                Ok(v) => v.as_u64().unwrap_or(12),
                Err(e) => {
                    eprintln!("Watchdog scan failed: {e}");
                    12
                }
            };
            tokio::time::sleep(Duration::from_secs(secs)).await;
        }
    })
}
pub async fn run(home: PathBuf, action: Action, json: bool) -> Result<()> {
    let team = Team::new(home);
    let v = work(team.clone(), Operation::Command(action)).await?;
    if json {
        println!("{}", serde_json::to_string_pretty(&v)?)
    } else {
        if let Some(c) = v.get("config") {
            println!(
                "Enabled {} | auto_stop {} | interval {}s | cooldown {}s | {} rules",
                c["enabled"],
                c["auto_stop"],
                c["interval_secs"],
                c["cooldown_secs"],
                c["rules"].as_array().unwrap().len()
            );
            println!(
                "Team bots {} | last scan {}",
                v["known_bots"], v["last_scan_at"]
            );
        }
        if let Some(ds) = v["detections"].as_array() {
            println!("{} detections", ds.len());
            for d in ds {
                println!(
                    "{} PID {} | {} | {}",
                    d["process"], d["pid"], d["bot"], d["cmdline"]
                )
            }
        }
        for a in v["alerts"].as_array().unwrap() {
            println!(
                "{} | {} PID {} | {} | Team post {} | wake {} {} | stopped {}",
                a["at"],
                a["process"],
                a["pid"],
                a["bot"],
                a["team_post_id"],
                a["wake_status"],
                a["wake_preview"],
                a["auto_stopped"]
            );
        }
    }
    let _ = tokio::time::timeout(Duration::from_secs(30), team.wait_watchdog_wakes()).await;
    Ok(())
}

use crate::dashboard::DashboardState;
use axum::{extract::State, http::StatusCode, Json};
type Reply = std::result::Result<Json<Value>, StatusCode>;
async fn http(s: DashboardState, op: Operation) -> Reply {
    work(s.companion.team().clone(), op)
        .await
        .map(Json)
        .map_err(|e| match e {
            OsMiniError::Invalid(_) | OsMiniError::Json(_) => StatusCode::BAD_REQUEST,
            _ => StatusCode::INTERNAL_SERVER_ERROR,
        })
}
pub(crate) async fn get(State(s): State<DashboardState>) -> Reply {
    http(s, Operation::Command(Action::Status)).await
}
pub(crate) async fn update(State(s): State<DashboardState>, Json(v): Json<Value>) -> Reply {
    http(s, Operation::Update(v)).await
}
pub(crate) async fn test(State(s): State<DashboardState>, body: Option<Json<Simulation>>) -> Reply {
    http(
        s,
        Operation::Command(Action::Test(body.map(|v| v.0).unwrap_or_default())),
    )
    .await
}
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub(crate) struct Dismiss {
    id: Option<String>,
}
pub(crate) async fn dismiss(State(s): State<DashboardState>, body: Option<Json<Dismiss>>) -> Reply {
    http(s, Operation::Dismiss(body.and_then(|v| v.0.id))).await
}

#[cfg(test)]
mod tests {
    use super::*;
    fn matches(p: &[ProcessInfo]) -> Vec<Detection> {
        evaluate_snapshot(&WatchdogConfig::default(), p, 99, &[])
    }
    #[test]
    fn preview_urls_and_flags() {
        let show = |cmd: &str| {
            preview(&ProcessInfo {
                name: "chrome.exe".into(),
                cmdline: cmd.into(),
                ..Default::default()
            })
        };
        assert_eq!(show(r#""C:\Program Files\chrome.exe" --headless about:blank http://localhost:8080/a https://example.org/?q=rust file:///C:/test"#),
            "chrome.exe --headless about:blank http://localhost:8080/a https://example.org/?q=rust file:///C:/test");
        assert_eq!(show("https://me:bad@test/a?q=yes&%61pi_key=bad#access_token=bad"),
            "chrome.exe https://[REDACTED]@test/a?q=yes&%61pi_key=[REDACTED]#access_token=[REDACTED]");
        assert_eq!(
            show("chrome.exe\0--password\0bad bad\0about:blank\0"),
            "chrome.exe --password [REDACTED] about:blank"
        );
        for arg in [
            r#"--token "bad bad""#,
            "--password 'bad bad'",
            "--token=bad",
            "--password=bad",
            "Bearer bad",
            "Authorization: Bearer bad",
            "Cookie: sid=bad; foo=bad",
            "--api-key=bad",
            "sk-bad",
            "ghp_bad",
            "eyJbad.test.sig",
            "--token=https://bad",
            "--token Bearer bad",
            "--header=Authorization: Bearer bad",
            r#"--password "bad\" bad""#,
            r#"--header="Cookie: foo=bad""#,
        ] {
            let snippet = show(&format!("--headless {arg} about:blank"));
            assert!(
                !snippet.contains("bad")
                    && snippet.contains(MASK)
                    && snippet.ends_with("about:blank"),
                "{snippet}"
            );
        }
        assert_eq!(show(&"界".repeat(300)).chars().count(), 220);
    }
    #[test]
    fn automation_and_exclusions() {
        let mut p = Simulation::default().snapshot();
        for parent in ["python.exe", "node.exe", "POWERSHELL.EXE"] {
            p[1].name = parent.into();
            assert_eq!(matches(&p).len(), 1);
        }
        p[0].cmdline = "chrome.exe https://example.org".into();
        assert!(matches(&p).is_empty());
        p[0].name = "MSEdge.EXE".into();
        p[0].cmdline = "--profile=Playwright".into();
        p[1].name = "node.exe".into();
        assert_eq!(matches(&p).len(), 1);
        p[1].name = "explorer.exe".into();
        assert!(matches(&p).is_empty());
        p[1].name = "python".into();
        p[0].exe = Some(r"C:\Users\user\OSminiAI\osminibrowser\headless_shell.exe".into());
        p[0].cmdline = "--headless".into();
        assert!(matches(&p).is_empty());
        p[0].exe = None;
        p[0].env.insert("OSMINIAI_MANAGED".into(), "1".into());
        assert!(matches(&p).is_empty());
        p[0].env.clear();
        p[1].ppid = 99;
        assert!(matches(&p).is_empty());
        p[1].ppid = 0;
        p[1].name = "osminiai.exe".into();
        assert!(matches(&p).is_empty());
    }
    #[test]
    fn attribution_priority_and_boundaries() {
        let mut p = Simulation::default().snapshot();
        for (dir, bot) in [
            ("vfx-anime-shots", "VFX & 3D"),
            ("qa-layout", "QA"),
            ("md-load", "Mechanics"),
            ("ad-hair", "Art"),
            ("gm-ui", "Gamemaker"),
            ("load-assets", UNKNOWN),
        ] {
            p[0].cwd = Some(format!("/jobs/{dir}"));
            assert_eq!(matches(&p)[0].bot, bot);
        }
        p[1].cmdline = r"python C:\AI\VFX_test\run.py".into();
        assert_eq!(matches(&p)[0].bot, "VFX & 3D");
        p[1].env.insert("OSMINIAI_BOT".into(), "Parent".into());
        assert_eq!(matches(&p)[0].bot, "Parent");
        p[0].env.insert("OSMINIAI_AGENT".into(), "Child".into());
        assert_eq!(matches(&p)[0].bot, "Child");
    }
    #[test]
    fn custom_job_and_registered_bot() {
        let mut c = WatchdogConfig::default();
        c.rules.push(WatchdogRule {
            id: "render".into(),
            process_names: vec!["render".into()],
            ..Default::default()
        });
        let p = [ProcessInfo {
            pid: 20,
            name: "render".into(),
            cwd: Some("/Foo/Studio/job".into()),
            ..Default::default()
        }];
        let check = |c: &WatchdogConfig| {
            evaluate_snapshot(c, &p, 99, &["Studio".into()])[0]
                .bot
                .clone()
        };
        assert_eq!(check(&c), "Studio");
        c.bot_mappings.push(BotMapping {
            pattern: "foo".into(),
            bot: "Custom".into(),
        });
        assert_eq!(check(&c), "Custom")
    }
    #[test]
    fn helpers_cannot_consume_parent_cooldown() {
        let mut p = Simulation::default().snapshot();
        let mut helper = p[0].clone();
        helper.ppid = p[0].pid;
        helper.pid += 1;
        p.insert(0, helper);
        let found = matches(&p);
        assert_eq!(found[0].pid, p[1].pid);
        assert_eq!(found[0].job_signature, found[1].job_signature);
    }

    #[test]
    fn cooldown() {
        let mut state = WatchdogState::default();
        let mut p = Simulation::default().snapshot();
        let d = &matches(&p)[0];
        assert!(state.admit(d, 100, 300));
        p[0].pid += 1;
        assert!(!state.admit(&matches(&p)[0], 399, 300));
        p[0].ppid += 10;
        p[1].pid += 10;
        assert!(state.admit(&matches(&p)[0], 399, 300));
        assert!(state.admit(d, 400, 300))
    }
    #[test]
    fn defaults_and_partial_update() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let mut c = WatchdogConfig::load(home).unwrap();
        assert!(c.enabled && !c.auto_stop);
        c.interval_secs = 1;
        c.cooldown_secs = 99;
        c.save(home).unwrap();
        let team = Team::new(home.into());
        let v = execute(&team, Operation::Update(json!({"enabled":false}))).unwrap();
        assert_eq!(v["config"]["interval_secs"], 5);
        let c = WatchdogConfig::load(home).unwrap();
        assert!(!c.enabled);
        assert_eq!(c.cooldown_secs, 99);
    }
    #[tokio::test]
    async fn test_alert_uses_team_queue_and_never_stops() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        fs::create_dir(home.join("team")).unwrap();
        let history = home.join("team/history.json");
        host::save(&history,&json!({"posts":[],"messages":[],"bots":{"QA":{"action":{"kind":"command","argv":["secret-placeholder"]}}}})).unwrap();
        let team = Team::new(home.into());
        WatchdogConfig {
            auto_stop: true,
            ..Default::default()
        }
        .save(home)
        .unwrap();
        // The current-thread runtime won't poll dispatch until after we inspect the queue.
        for _ in 0..2 {
            let s = Simulation {
                bot: Some("QA".into()),
                cmdline: Some("--headless --token=private-value".into()),
                ..Default::default()
            };
            let result = execute(&team, Operation::Command(Action::Test(s))).unwrap();
            let a = &result["alerts"][0];
            assert_eq!(a["wake_triggered"], true);
            assert_eq!(a["wake_kind"], "command");
            assert_eq!(a["auto_stopped"], false);
            assert!(!result.to_string().contains("secret-placeholder"));
            let log: Value = read(&history).unwrap();
            assert!(!log.to_string().contains("private-value"));
            let msg = log["messages"].as_array().unwrap().last().unwrap();
            assert_eq!(msg["id"], a["message_id"]);
            assert!(msg["wake"].is_object());
            let post = log["posts"].as_array().unwrap().last().unwrap();
            assert_eq!(post["bot"], "OSminiAI Watchdog");
            assert_eq!(post["id"], a["team_post_id"]);
        }
        let v = execute(&team, Operation::Command(Action::Status)).unwrap();
        assert_eq!(v["active_alerts_count"], 2);
        assert_eq!(
            execute(&team, Operation::Dismiss(None)).unwrap()["active_alerts_count"],
            0
        )
    }
}
