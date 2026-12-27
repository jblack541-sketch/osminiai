use osminiai::companion::discovery;
use osminiai::companion::parse::{self, Pending};
use parse::{Kind, Update};
use same_file::Handle;
use std::{
    ffi::OsString,
    io::{self, Read, Write},
    path::PathBuf,
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::Duration,
};
use tokio::{sync::watch, time::Instant};

#[derive(clap::Args, Debug)]
pub(super) struct Args {
    #[arg(long, default_value = "Agent")]
    agent: String,
    /// Automatically narrate live coder sessions
    #[arg(long, conflicts_with_all=["command","stdin","file"])]
    sessions: bool,
    /// Minimum seconds between reports (default 12, minimum 5)
    #[arg(long)]
    every: Option<u32>,
    /// Follow a file from the beginning, or use - for stdin
    #[arg(long, conflicts_with_all=["command","stdin"])]
    file: Option<PathBuf>,
    #[arg(value_parser=["-"], conflicts_with="command")]
    stdin: Option<String>,
    #[arg(last=true, num_args=1..)]
    command: Vec<OsString>,
}

fn interval(flag: Option<u32>, env: Option<String>) -> Duration {
    Duration::from_secs(
        flag.or_else(|| env?.parse().ok())
            .unwrap_or(12)
            .max(5)
            .into(),
    )
}

struct Mini {
    client: reqwest::Client,
    endpoint: reqwest::Url,
    token: Option<String>,
    agent: String,
}

impl Mini {
    fn discover(
        home: PathBuf,
        url: Option<String>,
        token: Option<String>,
        agent: String,
    ) -> Option<Self> {
        let (url, _) = discovery::resolve(url, home).ok()?;
        Some(Self {
            endpoint: reqwest::Url::parse(&url)
                .ok()?
                .join("/api/companion/status")
                .ok()?,
            client: reqwest::Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_millis(400))
                .build()
                .ok()?,
            token: discovery::resolve_token(token),
            agent,
        })
    }
    async fn post(&self, state: &str, field: &str, text: &str) {
        let mut req = self.client.post(self.endpoint.clone());
        if let Some(token) = &self.token {
            req = req.bearer_auth(token);
        }
        let _ = req
            .json(&serde_json::json!({"agent":self.agent,"state":state,(field):text}))
            .send()
            .await;
    }
}

async fn report(mini: &Mini, mut rx: watch::Receiver<Option<Update>>, gap: Duration) {
    let mut ready = Instant::now();
    let mut pending = Pending::default();
    loop {
        tokio::select! {
            biased;
            changed = rx.changed() => {
                if changed.is_err() {
                    break;
                }
                if let Some(update) = rx.borrow_and_update().clone() {
                    pending.offer(update);
                }
            }
            _ = tokio::time::sleep_until(ready), if pending.next.is_some() => {}
        }
        if Instant::now() >= ready {
            if let Some(update) = pending.take() {
                ready = Instant::now() + gap;
                let field = if update.kind == Kind::Thinking {
                    "thinking"
                } else {
                    "message"
                };
                mini.post(
                    if update.kind == Kind::Error {
                        "error"
                    } else {
                        "working"
                    },
                    field,
                    &update.text,
                )
                .await;
            }
        }
    }
}

struct Feed {
    tx: watch::Sender<Option<Update>>,
    failed: AtomicBool,
}

impl Feed {
    fn line(&self, line: &[u8]) {
        if self.tx.is_closed() {
            return;
        }
        if let Some(update) = parse::line(&String::from_utf8_lossy(line)) {
            if update.kind == Kind::Error {
                self.failed.store(true, Ordering::Relaxed);
            }
            self.tx.send_replace(Some(update));
        }
    }

    // Forward chunks immediately, including partial lines and non-UTF8 bytes.
    fn drain(
        &self,
        mut input: impl Read,
        mut output: impl Write,
        line: &mut Vec<u8>,
    ) -> io::Result<u64> {
        let mut buf = [0; 16384];
        let mut total = 0;
        loop {
            let n = match input.read(&mut buf) {
                Ok(0) => return Ok(total),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                result => result?,
            };
            total += n as u64;
            output.write_all(&buf[..n])?;
            output.flush()?;
            if self.tx.is_closed() {
                continue;
            }
            for part in buf[..n].split_inclusive(|b| *b == b'\n') {
                if line.len() < 1024 * 1024 {
                    line.extend_from_slice(part);
                }
                if part.ends_with(b"\n") {
                    self.line(line);
                    line.clear();
                }
            }
        }
    }
    fn pipe(&self, input: impl Read, output: impl Write) -> io::Result<()> {
        let mut line = Vec::new();
        self.drain(input, output, &mut line)?;
        self.line(&line);
        Ok(())
    }

    fn follow(&self, path: PathBuf) -> io::Result<i32> {
        let mut file = std::fs::File::open(&path).and_then(Handle::from_file)?;
        let mut offset = 0;
        let mut line = Vec::new();
        loop {
            offset += self.drain(file.as_file_mut(), io::sink(), &mut line)?;
            thread::sleep(Duration::from_millis(250));
            let current = match std::fs::File::open(&path).and_then(Handle::from_file) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                result => result?,
            };
            if current != file || current.as_file().metadata()?.len() < offset {
                file = current;
                offset = 0;
                line.clear();
            }
        }
    }

    fn read(&self, args: Args) -> io::Result<i32> {
        if let Some(program) = args.command.first() {
            let mut cmd = Command::new(program);
            #[cfg(windows)]
            std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x08000000);
            let mut child = cmd
                .env(osminiai::native::AGENT_MARKER, "1")
                .args(&args.command[1..])
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()?;
            let stdout = child.stdout.take().unwrap();
            let stderr = child.stderr.take().unwrap();
            thread::scope(|scope| {
                scope.spawn(|| {
                    let _ = self.pipe(stdout, io::stdout().lock());
                });
                scope.spawn(|| {
                    let _ = self.pipe(stderr, io::stderr().lock());
                });
                let status = child.wait()?;
                #[cfg(unix)]
                {
                    use std::os::unix::process::ExitStatusExt;
                    if let Some(signal) = status.signal() {
                        return Ok(128 + signal);
                    }
                }
                Ok(status.code().unwrap_or(1))
            })
        } else if let Some(path) = args.file.filter(|p| p.as_os_str() != "-") {
            self.follow(path)
        } else {
            self.pipe(io::stdin().lock(), io::stdout().lock())?;
            Ok(0)
        }
    }
}

pub(super) async fn run(
    args: Args,
    home: PathBuf,
    url: Option<String>,
    token: Option<String>,
) -> osminiai::Result<()> {
    let gap = interval(args.every, std::env::var("OSMINIAI_WATCH_EVERY").ok());
    let mini = Mini::discover(home, url, token, args.agent.clone());
    if args.sessions {
        let mut mini = mini.ok_or_else(|| io::Error::other("Cannot discover Mini"))?;
        let mut scanner = osminiai::companion::sessions::Scanner::default();
        let stop = tokio::signal::ctrl_c();
        tokio::pin!(stop);
        loop {
            let events = scanner.poll(true, gap);
            for event in events {
                if event.state != "working" {
                    eprintln!("{} {} {}", event.agent, event.folder, event.state);
                }
                if event.state == "started" {
                    continue;
                }
                if args.agent == "Agent" {
                    mini.agent = event.agent.into();
                }
                mini.post(event.state, event.field, &event.text).await;
            }
            tokio::select! {
                _ = &mut stop => {
                    for (agent, folder) in scanner.active() {
                        eprintln!("{agent} {folder} stopped");
                    }
                    return Ok(())
                }
                _ = tokio::time::sleep(Duration::from_secs(2)) => {}
            }
        }
    }
    let (tx, rx) = watch::channel(None);
    let feed = Feed {
        tx,
        failed: AtomicBool::new(false),
    };
    let input = tokio::task::spawn_blocking(move || {
        let result = feed.read(args);
        (result, feed.failed.load(Ordering::Relaxed))
    });
    if let Some(mini) = &mini {
        report(mini, rx, gap).await;
    } else {
        drop(rx);
    }
    let (result, failed) = input.await.map_err(io::Error::other)?;
    if let Some(mini) = mini {
        if failed || !matches!(result, Ok(0)) {
            mini.post("error", "message", "Failed").await;
        } else {
            mini.post("done", "message", "Done").await;
        }
    }
    let code = result?;
    if code != 0 {
        std::process::exit(code);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    use Kind::*;

    #[test]
    fn events() {
        for (line, kind) in [
            (
                r#"{"type":"item.completed","item":{"type":"reasoning","text":"Update"}}"#,
                Thinking,
            ),
            (
                r#"{"type":"item.completed","item":{"type":"agent_message","text":"Update"}}"#,
                Said,
            ),
            (
                r#"{"type":"item.updated","item":{"type":"todo_list","items":[{"text":"Old","completed":true},{"text":"Update","completed":false}]}}"#,
                Step,
            ),
            (
                r#"{"msg":{"type":"agent_reasoning","text":"Update"}}"#,
                Thinking,
            ),
            (r#"{"msg":{"type":"agent_message","text":"Update"}}"#, Said),
            (
                r#"{"msg":{"type":"task_complete","last_agent_message":"Update"}}"#,
                Said,
            ),
            (
                r#"{"msg":{"type":"plan_update","plan":[{"step":"Later","status":"pending"},{"step":"Update","status":"in_progress"}]}}"#,
                Step,
            ),
            (
                r#"{"msg":{"type":"stream_error","message":"Update"}}"#,
                Error,
            ),
            (
                r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Update"}]}}"#,
                Said,
            ),
            (
                r#"{"type":"assistant","message":{"content":[{"type":"thinking","thinking":"Update"}]}}"#,
                Thinking,
            ),
            (
                r#"{"type":"message.part.updated","properties":{"part":{"type":"reasoning","text":"Update"}}}"#,
                Thinking,
            ),
            (" Update ", Said),
        ] {
            assert_eq!(
                parse::line(line),
                Some(Update {
                    kind,
                    text: "Update".into()
                }),
                "{line}"
            );
        }
    }

    #[test]
    fn ignores_tools() {
        for line in [
            r#"{"type":"item.started","item":{"type":"command_execution","command":"ls"}}"#,
            r#"{"type":"item.completed","item":{"type":"command_execution","text":"ls"}}"#,
            r#"{"msg":{"type":"exec_command_begin"}}"#,
            r#"{"msg":{"type":"exec_command_end"}}"#,
            "  ",
        ] {
            assert!(parse::line(line).is_none());
        }
    }

    #[test]
    fn cleaning() {
        assert_eq!(
            parse::line("\x1b[31m## - **Check** __the__ [docs](url)   `now`.\x1b[0m More.")
                .unwrap()
                .text,
            "Check the docs now."
        );
        let text = parse::line(&"word ".repeat(48)).unwrap().text;
        assert_eq!(text.chars().count(), 239);
        let text = parse::line(&"word ".repeat(50)).unwrap().text;
        assert!(text.ends_with("word…") && text.chars().count() == 240);
    }

    #[test]
    fn suppression_and_latest() {
        let mut p = Pending::default();
        p.offer(parse::line("Running unit tests").unwrap());
        p.take().unwrap();
        for s in ["RUNNING-unit tests!", "Running unit test"] {
            p.offer(parse::line(s).unwrap());
            assert!(p.take().is_none());
        }
        p.offer(parse::line("Updating docs").unwrap());
        p.offer(parse::line("Building release").unwrap());
        assert_eq!(p.take().unwrap().text, "Building release");
    }

    #[test]
    fn gap() {
        assert_eq!(interval(None, None).as_secs(), 12);
        assert_eq!(interval(None, Some("18".into())).as_secs(), 18);
        assert_eq!(interval(Some(1), Some("18".into())).as_secs(), 5);
    }

    #[test]
    fn arguments() {
        use super::super::{Cli, Commands, CompanionAction};
        let parse = |args: &[&str]| {
            Cli::try_parse_from(
                ["osminiai", "companion", "watch"]
                    .into_iter()
                    .chain(args.iter().copied()),
            )
        };
        for args in [&[][..], &["-"], &["--file", "-"], &["--file", "log"]] {
            parse(args).unwrap();
        }
        parse(&["--sessions", "--agent", "Laptop", "--every", "20"]).unwrap();
        assert!(parse(&["--sessions", "--", "echo"]).is_err());
        assert!(parse(&["--file", "log", "--", "echo"]).is_err());
        let cli = parse(&[
            "--agent",
            "Codex",
            "--every",
            "7",
            "--url",
            "http://localhost",
            "--token",
            "secret",
            "--",
            "codex",
            "exec",
            "--json",
        ])
        .unwrap();
        let Some(Commands::Companion {
            action: CompanionAction::Watch(args),
            ..
        }) = cli.command
        else {
            panic!()
        };
        assert_eq!(args.command, ["codex", "exec", "--json"]);
        assert_eq!(args.every, Some(7));
    }
}
