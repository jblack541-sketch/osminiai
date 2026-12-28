//! Opt-in local usage records. Only adapter failures include bounded, redacted diagnostics.
use chrono::{DateTime, FixedOffset, Local, NaiveDate};
use clap::{Args, Subcommand};
use regex_automata::meta::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    env, fs,
    io::{self, BufRead, Write},
    path::{Path, PathBuf},
    time::Instant,
};

#[derive(Debug, Subcommand)]
pub enum Action {
    On {
        #[arg(long)]
        json: bool,
        #[arg(long)]
        bot: Option<String>,
        #[arg(long)]
        dir: Option<PathBuf>,
    },
    Off {
        #[arg(long)]
        json: bool,
    },
    Status {
        #[arg(long)]
        json: bool,
    },
    Log(Box<Fields>),
    Idea {
        text: String,
    },
    Summary {
        #[arg(long)]
        dir: Option<PathBuf>,
        #[arg(long)]
        bot: Option<String>,
        #[arg(long)]
        since: Option<NaiveDate>,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Default, Args, Serialize, Deserialize)]
pub struct Fields {
    #[arg(long,default_value="task",value_parser=["task","command","failure","retry","workaround","idea"])]
    kind: String,
    #[arg(long, default_value = "")]
    task: String,
    #[arg(long,value_parser=["ok","fail","error","skipped"])]
    status: Option<String>,
    #[arg(long)]
    duration_ms: Option<u64>,
    #[arg(long)]
    retries: Option<u64>,
    #[arg(long, allow_negative_numbers = true)]
    exit_code: Option<i32>,
    #[arg(long)]
    workaround: Option<String>,
    #[arg(long)]
    idea: Option<String>,
    #[arg(long)]
    note: Option<String>,
    #[arg(skip)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct Entry {
    ts: DateTime<FixedOffset>,
    bot: String,
    source: String,
    #[serde(flatten)]
    fields: Fields,
    version: String,
    os: String,
    host: Option<String>,
}

#[derive(Default, Serialize, Deserialize)]
struct Settings {
    enabled: bool,
    bot: Option<String>,
    dir: Option<PathBuf>,
}

fn sanitize(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars().take(64) {
        out.push(
            if c.is_ascii_alphanumeric()
                || matches!(c, '_' | '-')
                || (c == '.' && !out.ends_with('.'))
            {
                c.to_ascii_lowercase()
            } else {
                '-'
            },
        );
    }
    if out.is_empty() || out == "." {
        return "unknown".into();
    }
    // Windows reserves device names even when followed by an extension.
    let stem = out.split('.').next().unwrap();
    if matches!(stem, "con" | "prn" | "aux" | "nul")
        || matches!(
            stem.as_bytes(),
            [b'c', b'o', b'm', b'1'..=b'9'] | [b'l', b'p', b't', b'1'..=b'9']
        )
    {
        out.insert(0, '_');
        out.truncate(64);
    }
    if out.ends_with('.') {
        out.pop();
        out.push('-');
    }
    out
}

fn override_enabled() -> Option<bool> {
    match env::var("OSMINIAI_USAGE_LOG")
        .ok()?
        .to_ascii_lowercase()
        .as_str()
    {
        "1" | "on" | "true" => Some(true),
        "0" | "off" | "false" => Some(false),
        _ => None,
    }
}

struct Destination {
    dir: PathBuf,
    bot: String,
}
impl Destination {
    fn resolve(home: &Path, s: &Settings) -> Self {
        let bot = env::var("OSMINIAI_BOT")
            .ok()
            .or_else(|| s.bot.clone())
            .unwrap_or_default();
        let dir = env::var_os("OSMINIAI_USAGE_DIR")
            .map(PathBuf::from)
            .or_else(|| s.dir.clone())
            .unwrap_or_else(|| home.join("usage"));
        let dir = std::path::absolute(&dir).unwrap_or(dir);
        Self {
            dir: dunce::simplified(&dir).to_owned(),
            bot: sanitize(&bot),
        }
    }
    fn file(&self, date: NaiveDate) -> PathBuf {
        self.dir.join(&self.bot).join(format!("{date}.jsonl"))
    }
    fn append(self, mut fields: Fields, source: &str) {
        for text in [
            Some(&mut fields.task),
            fields.workaround.as_mut(),
            fields.idea.as_mut(),
            fields.note.as_mut(),
        ]
        .into_iter()
        .flatten()
        {
            *text = redact(text);
        }
        let now = Local::now();
        let file = self.file(now.date_naive());
        let entry = Entry {
            ts: now.fixed_offset(),
            bot: self.bot,
            fields,
            source: source.into(),
            version: env!("CARGO_PKG_VERSION").into(),
            os: env::consts::OS.into(),
            host: None,
        };
        if let Err(e) = write_line(&file, &entry) {
            eprintln!("usage log warning: {e}");
        }
    }
}
fn write_line(path: &Path, entry: &Entry) -> crate::Result<()> {
    let mut line = serde_json::to_vec(entry)?;
    line.push(b'\n');
    fs::create_dir_all(path.parent().unwrap())?;
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    if file.write(&line)? != line.len() {
        return Err(io::Error::from(io::ErrorKind::WriteZero).into());
    }
    Ok(())
}

fn load(path: &Path) -> crate::Result<Option<Settings>> {
    match fs::read(path) {
        Ok(data) => Ok(Some(serde_json::from_slice(&data)?)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

#[derive(Default, Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub(crate) struct Today {
    date: NaiveDate,
    commands: u64,
    failures: u64,
    duration_ms: u64,
}
pub(crate) fn today(home: &Path, bot: &str) -> Option<Today> {
    let s = load(&home.join("usage-log.json")).ok()?.unwrap_or_default();
    if !override_enabled().unwrap_or(s.enabled) {
        return None;
    }
    let mut dest = Destination::resolve(home, &s);
    dest.bot = sanitize(bot);
    let mut t = Today {
        date: Local::now().date_naive(),
        ..Default::default()
    };
    if let Ok(file) = fs::File::open(dest.file(t.date)) {
        for line in io::BufReader::new(file).lines().map_while(Result::ok) {
            if let Ok(e) = serde_json::from_str::<Entry>(&line) {
                if e.bot == dest.bot && e.ts.date_naive() == t.date && e.fields.kind == "command" {
                    t.commands += 1;
                    t.failures += u64::from(
                        matches!(e.fields.status.as_deref(), Some("fail" | "error"))
                            || e.fields.exit_code.is_some_and(|c| c != 0),
                    );
                    t.duration_ms = t
                        .duration_ms
                        .saturating_add(e.fields.duration_ms.unwrap_or_default());
                }
            }
        }
    }
    Some(t)
}
pub struct Timer {
    dest: Destination,
    task: String,
    start: Instant,
}
impl Timer {
    pub fn start(home: PathBuf, task: String) -> Option<Self> {
        let force = override_enabled();
        if force == Some(false) {
            return None;
        }
        let s = load(&home.join("usage-log.json"))
            .unwrap_or_else(|e| {
                eprintln!("usage log warning: {e}");
                None
            })
            .unwrap_or_default();
        force.unwrap_or(s.enabled).then(|| Self {
            dest: Destination::resolve(&home, &s),
            task,
            start: Instant::now(),
        })
    }
    pub fn finish(self, code: i32) {
        self.finish_with_error(code, None)
    }
    pub fn finish_with_error(self, code: i32, error: Option<&crate::OsMiniError>) {
        let error = error
            .filter(|_| self.task == "adapters run")
            .map(|e| diagnostic(&e.to_string()));
        self.dest.append(
            Fields {
                kind: "command".into(),
                task: self.task,
                status: Some(if code == 0 { "ok" } else { "fail" }.into()),
                error,
                exit_code: Some(code),
                duration_ms: Some(self.start.elapsed().as_millis() as u64),
                ..Default::default()
            },
            "auto",
        );
    }
}

pub fn run(home: PathBuf, action: Action) -> crate::Result<()> {
    let path = home.join("usage-log.json");
    let saved = match load(&path) {
        Err(e) if matches!(action, Action::Log(_) | Action::Idea { .. }) => {
            eprintln!("usage log warning: {e}");
            return Ok(());
        }
        other => other?,
    };
    let force = override_enabled();
    let source = if force.is_some() {
        "OSMINIAI_USAGE_LOG"
    } else if saved.is_some() {
        "usage-log.json"
    } else {
        "default"
    };
    let mut s = saved.unwrap_or_default();
    let enabled = force.unwrap_or(s.enabled);
    let dest = Destination::resolve(&home, &s);
    match action {
        Action::On { bot, dir, json } => {
            s.enabled = true;
            let mut target = dest;
            if let Some(name) = bot {
                target.bot = sanitize(&name);
                s.bot = Some(target.bot.clone());
            }
            if let Some(folder) = dir {
                target.dir = dunce::simplified(&std::path::absolute(folder)?).to_owned();
                s.dir = Some(target.dir.clone());
            }
            fs::create_dir_all(&home)?;
            fs::write(path, serde_json::to_vec_pretty(&s)?)?;
            if json {
                println!("{}", json!({"ok":true,"enabled":true}));
                return Ok(());
            }
            println!(
                "Usage logging enabled for {} in {}",
                target.bot,
                target.dir.join(&target.bot).display()
            );
        }
        Action::Off { json } => {
            s.enabled = false;
            fs::create_dir_all(home)?;
            fs::write(path, serde_json::to_vec_pretty(&s)?)?;
            if json {
                println!("{}", json!({"ok":true,"enabled":false}))
            } else {
                println!("Usage logging disabled");
            }
        }
        Action::Status { json } => {
            let file = dest.file(Local::now().date_naive());
            if json {
                println!(
                    "{}",
                    json!({"enabled":enabled,"source":source,"bot":dest.bot,"dir":dest.dir,"file":file})
                )
            } else {
                println!(
                    "Usage logging {} ({source})\nBot: {}\nDirectory: {}\nFile: {}",
                    if enabled { "enabled" } else { "disabled" },
                    dest.bot,
                    dest.dir.display(),
                    file.display()
                )
            }
        }
        Action::Summary {
            dir,
            bot,
            since,
            json,
        } => {
            let root = dir.or(s.dir).unwrap_or(dest.dir);
            summary(
                dunce::simplified(&root),
                bot.as_deref().map(sanitize),
                since,
                json,
            )?;
        }
        _ if !enabled => eprintln!("Usage logging is disabled"),
        Action::Log(fields) => dest.append(*fields, "manual"),
        Action::Idea { text } => dest.append(
            Fields {
                kind: "idea".into(),
                idea: Some(text),
                ..Default::default()
            },
            "manual",
        ),
    }
    Ok(())
}

pub(crate) fn diagnostic(text: &str) -> String {
    redact(text)
        .replace(char::is_control, " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(800)
        .collect()
}

fn redact(text: &str) -> String {
    use std::sync::LazyLock;
    static PATTERN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?i)([a-z][a-z0-9+.-]*://[^\s?]*)\?[^\s]*|(\b(?:token|secret|password|passwd|api_key|apikey|key|auth|authorization|code|credential)["']?\s*[:=]\s*(?:bearer\s+)?|\bbearer\s+)(?:"(?:\\.|[^"\\])*"|'[^']*'|[^\s,;&]+)|(?:sk-|ghp_|gho_|github_pat_|xox|akia|eyj)[^\s,;&]*|([a-z0-9_-]{24,})"#).unwrap()
    });
    let mut out = String::new();
    let mut end = 0;
    for cap in PATTERN.captures_iter(text) {
        let m = cap.get_match().unwrap();
        out.push_str(&text[end..m.start()]);
        if let Some(url) = cap.get_group(1) {
            out.push_str(&redact(&text[url.range()]));
        } else if let Some(token) = cap.get_group(3) {
            let t = &text[token.range()];
            if t.bytes().any(|c| c.is_ascii_digit()) && t.bytes().any(|c| c.is_ascii_alphabetic()) {
                out.push_str("[REDACTED]")
            } else {
                out.push_str(t)
            }
        } else {
            if let Some(key) = cap.get_group(2) {
                out.push_str(&text[key.range()])
            }
            out.push_str("[REDACTED]");
        }
        end = m.end();
    }
    out.push_str(&text[end..]);
    out.chars().take(2000).collect()
}

#[derive(Default)]
struct Timing {
    count: usize,
    failures: usize,
    samples: Vec<u64>,
}
impl Timing {
    fn add(&mut self, duration: Option<u64>, failed: bool) {
        self.count += 1;
        self.failures += usize::from(failed);
        self.samples.extend(duration);
    }
    fn report(mut self) -> Value {
        self.samples.sort_unstable();
        let n = self.samples.len();
        let median =
            (n > 0).then(|| (self.samples[(n - 1) / 2] as f64 + self.samples[n / 2] as f64) / 2.);
        let avg = (n > 0).then(|| self.samples.iter().map(|&v| v as f64).sum::<f64>() / n as f64);
        json!({"count":self.count,"failures":self.failures,"avg_ms":avg,"median_ms":median,"max_ms":self.samples.last()})
    }
}
fn report<'a>(entries: impl Iterator<Item = &'a Entry>) -> Value {
    let mut kinds = BTreeMap::new();
    let mut statuses = BTreeMap::new();
    let mut failed_tasks = BTreeMap::new();
    let mut timings = BTreeMap::<_, Timing>::new();
    let mut commands = BTreeMap::<_, Timing>::new();
    let mut ideas = vec![];
    let mut workarounds = vec![];
    let (mut total, mut failures, mut retries, mut workaround_count) =
        (0usize, 0usize, 0u64, 0usize);
    for e in entries {
        let f = &e.fields;
        total += 1;
        *kinds.entry(&f.kind).or_insert(0usize) += 1;
        if let Some(status) = &f.status {
            *statuses.entry(status).or_insert(0usize) += 1;
        }
        let failed = f.kind == "failure"
            || matches!(f.status.as_deref(), Some("fail" | "error"))
            || f.exit_code.is_some_and(|v| v != 0);
        if failed {
            failures += 1;
            if !f.task.is_empty() {
                *failed_tasks.entry(&f.task).or_insert(0usize) += 1;
            }
        }
        retries = retries.saturating_add(f.retries.unwrap_or(u64::from(f.kind == "retry")));
        if f.workaround.is_some() || f.kind == "workaround" {
            workaround_count += 1;
        }
        if workarounds.len() < 20 {
            workarounds.extend(f.workaround.as_ref());
        }
        if let Some(idea) = &f.idea {
            if ideas.len() < 30 {
                ideas.push(json!({"bot":e.bot,"date":e.ts.date_naive().to_string(),"idea":idea}));
            }
        }
        if f.duration_ms.is_some() && !f.task.is_empty() {
            timings
                .entry(&f.task)
                .or_default()
                .add(f.duration_ms, failed);
        }
        if e.source == "auto" && f.kind == "command" {
            commands
                .entry(&f.task)
                .or_default()
                .add(f.duration_ms, failed);
        }
    }
    let mut failed_tasks: Vec<_> = failed_tasks.into_iter().collect();
    failed_tasks.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    let failed_tasks: Vec<_> = failed_tasks
        .into_iter()
        .take(10)
        .map(|(task, count)| json!({"task":task,"count":count}))
        .collect();
    let mut timings: Vec<_> = timings.into_iter().collect();
    timings.sort_by_key(|(_, t)| std::cmp::Reverse(t.count));
    let timings: Vec<_> = timings
        .into_iter()
        .take(15)
        .map(|(task, t)| {
            let mut v = t.report();
            v["task"] = json!(task);
            v
        })
        .collect();
    let commands: BTreeMap<_, _> = commands
        .into_iter()
        .map(|(name, t)| (name, t.report()))
        .collect();
    json!({
        "total": total, "by_kind": kinds, "by_status": statuses,
        "failures": failures, "failed_tasks": failed_tasks, "retries": retries,
        "workaround_count": workaround_count, "workarounds": workarounds,
        "ideas": ideas, "timings": timings, "commands": commands
    })
}

fn files(
    root: &Path,
    descend: bool,
    bot: Option<&str>,
    paths: &mut Vec<PathBuf>,
) -> io::Result<()> {
    let children = match fs::read_dir(root) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        result => result?,
    };
    for child in children {
        let child = child?;
        let ty = child.file_type()?;
        let path = child.path();
        if descend && ty.is_dir() && bot.is_none_or(|name| child.file_name() == name) {
            files(&path, false, None, paths)?
        } else if ty.is_file() && path.extension().is_some_and(|x| x == "jsonl") {
            paths.push(path)
        }
    }
    Ok(())
}
fn summary(
    root: &Path,
    bot: Option<String>,
    since: Option<NaiveDate>,
    json: bool,
) -> crate::Result<()> {
    let mut paths = vec![];
    files(root, true, bot.as_deref(), &mut paths)?;
    let mut entries = vec![];
    let mut malformed = 0usize;
    for path in paths {
        for line in io::BufReader::new(fs::File::open(path)?).split(b'\n') {
            let line = line?;
            if std::str::from_utf8(&line).is_ok_and(|s| s.trim().is_empty()) {
                continue;
            }
            let Ok(e) = serde_json::from_slice::<Entry>(&line) else {
                malformed += 1;
                continue;
            };
            if !matches!(e.source.as_str(), "auto" | "manual")
                || !matches!(
                    e.fields.kind.as_str(),
                    "task" | "command" | "failure" | "retry" | "workaround" | "idea"
                )
                || !matches!(
                    e.fields.status.as_deref(),
                    None | Some("ok" | "fail" | "error" | "skipped")
                )
            {
                malformed += 1;
                continue;
            }
            if bot.as_ref().is_some_and(|b| b != &e.bot)
                || since.is_some_and(|date| e.ts.date_naive() < date)
            {
                continue;
            }
            entries.push(e);
        }
    }
    entries.sort_by(|a, b| b.ts.cmp(&a.ts));
    let mut groups = BTreeMap::<_, Vec<_>>::new();
    for e in &entries {
        groups.entry(&e.bot).or_default().push(e);
    }
    let bots: BTreeMap<_, _> = groups
        .into_iter()
        .map(|(name, rows)| (name, report(rows.into_iter())))
        .collect();
    let overall = report(entries.iter());
    if json {
        println!(
            "{}",
            json!({"overall":overall,"bots":bots,"malformed":malformed})
        );
    } else {
        print_report("Overall", &overall);
        for (name, r) in bots {
            print_report(name, &r);
        }
        println!("Malformed lines skipped: {malformed}");
    }
    Ok(())
}
fn print_report(name: &str, r: &Value) {
    println!(
        "{name}\nTotal entries: {}\nFailures: {}\nRetries: {}\nWorkaround count: {}",
        r["total"], r["failures"], r["retries"], r["workaround_count"]
    );
    for key in ["by_kind", "by_status"] {
        println!("{}:", key.replace('_', " "));
        for (label, count) in r[key].as_object().unwrap() {
            println!("  {label}: {count}");
        }
    }
    println!("Failed tasks:");
    for item in r["failed_tasks"].as_array().unwrap() {
        println!("  {}: {}", item["task"], item["count"]);
    }
    println!("Workarounds:");
    for item in r["workarounds"].as_array().unwrap() {
        println!("  {item}");
    }
    println!("Ideas:");
    for item in r["ideas"].as_array().unwrap() {
        println!("  {} {}: {}", item["date"], item["bot"], item["idea"]);
    }
    println!("Task timings:");
    for item in r["timings"].as_array().unwrap() {
        print_timing(item["task"].as_str().unwrap(), item);
    }
    println!("Automatic commands:");
    for (name, item) in r["commands"].as_object().unwrap() {
        print_timing(name, item);
    }
}

fn print_timing(name: &str, item: &Value) {
    println!(
        "  {name:?}: {} runs, {} failures, avg {} ms, median {} ms, max {} ms",
        item["count"], item["failures"], item["avg_ms"], item["median_ms"], item["max_ms"]
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn windows_bot_folders() {
        for name in [
            "CON", "prn", "Aux", "nul.x", "com1", "COM9.log", "lpt1", "LPT9",
        ] {
            assert_eq!(sanitize(name), format!("_{}", name.to_ascii_lowercase()));
        }
        for name in ["com0", "com10", "lpt0", "lpt10", "console", "bot.x"] {
            assert_eq!(sanitize(name), name);
        }
        for name in ["bot.".to_owned(), format!("nul.{}.", "a".repeat(58))] {
            let folder = sanitize(&name);
            assert!(!folder.ends_with('.'));
            assert!(folder.len() <= 64);
            assert_eq!(sanitize(&folder), folder);
        }
    }

    #[test]
    fn timing_statistics() {
        let mut timing = Timing::default();
        for value in [20, 5, 10, 25] {
            timing.add(Some(value), value == 20);
        }
        assert_eq!(
            timing.report(),
            json!({"count":4,"failures":1,"avg_ms":15.0,"median_ms":15.0,"max_ms":25})
        );
    }

    #[test]
    fn secrets() {
        for key in [
            "token",
            "SECRET",
            "password",
            "passwd",
            "api_key",
            "apiKey",
            "key",
            "auth",
            "authorization",
            "code",
            "credential",
        ] {
            for sep in ["=", ": "] {
                assert_eq!(
                    redact(&format!("{key}{sep}hidden")),
                    format!("{key}{sep}[REDACTED]")
                );
            }
        }
        assert_eq!(
            redact("Authorization: Bearer abc"),
            "Authorization: Bearer [REDACTED]"
        );
        assert_eq!(redact("Bearer abc"), "Bearer [REDACTED]");
        assert_eq!(
            redact("https://example.org/page?q=hidden next"),
            "https://example.org/page next"
        );
        for secret in [
            "sk-a",
            "ghp_a",
            "gho_a",
            "github_pat_a",
            "xoxb-a",
            "AKIAa",
            "eyJ.a.b",
            "abcdefghijklmnopqrstuvw1",
        ] {
            assert_eq!(redact(secret), "[REDACTED]");
        }
        assert_eq!(redact(&"界".repeat(2100)).chars().count(), 2000);
    }
}

#[test]
fn old_adapter_entry_and_diagnostic() {
    let old: Entry = serde_json::from_value(json!({
        "ts":"2025-01-01T00:00:00Z","bot":"test","source":"auto","kind":"command",
        "task":"adapters run","status":"fail","version":"1","os":"test"
    }))
    .unwrap();
    assert!(old.fields.error.is_none());
    let text = diagnostic(&format!("failed\r\nTOKEN=hidden {}", "界".repeat(900)));
    assert_eq!(text.chars().count(), 800);
    assert!(!text.contains("hidden") && !text.contains(char::is_control));
}
