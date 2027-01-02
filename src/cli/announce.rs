use super::*;
use std::{env, path::Path, time::Duration};

pub(super) struct Announcement {
    client: reqwest::Client,
    endpoint: String,
    agent: String,
    messages: [String; 3],
}

fn disabled(setting: &str, args: impl Iterator<Item = std::ffi::OsString>) -> bool {
    setting == "1"
        || setting.eq_ignore_ascii_case("true")
        || args
            .into_iter()
            .any(|arg| matches!(arg.to_str(), Some("--help" | "-h" | "--version" | "-V")))
}

pub(super) async fn start(cli: &Cli, home: &Path) -> Option<Announcement> {
    if disabled(
        &env::var("OSMINIAI_NO_COMPANION").unwrap_or_default(),
        env::args_os().skip(1),
    ) {
        return None;
    }
    let messages = summary(cli.command.as_ref()?)?;
    let (url, _) = osminiai::companion::discovery::resolve(None, home.to_owned()).ok()?;
    let endpoint = reqwest::Url::parse(&url)
        .ok()?
        .join("/api/companion/status")
        .ok()?
        .to_string();
    let timeout = Duration::from_millis(150);
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(timeout)
        .timeout(timeout)
        .build()
        .ok()?;
    let agent = env::var("OSMINIAI_AGENT")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "OSminiAI CLI".into());
    let report = Announcement {
        client,
        endpoint,
        agent,
        messages,
    };
    report.post("working", 0).await.ok()?;
    Some(report)
}

impl Announcement {
    async fn post(&self, state: &str, index: usize) -> reqwest::Result<()> {
        let mut request = self.client.post(&self.endpoint);
        if let Some(token) = osminiai::companion::discovery::resolve_token(None) {
            request = request.bearer_auth(token);
        }
        request
            .json(&serde_json::json!({
                "agent": self.agent, "state": state, "message": self.messages[index]
            }))
            .send()
            .await?
            .error_for_status()?;
        Ok(())
    }
}

pub(super) async fn finish(report: &Option<Announcement>, success: bool) {
    if let Some(report) = report {
        let _ = if success {
            report.post("done", 1).await
        } else {
            report.post("error", 2).await
        };
    }
}

fn named(label: &str, name: &str) -> String {
    let short: String = name.chars().take(40).collect();
    let suffix = if short.len() < name.len() { "…" } else { "" };
    format!("{label} '{short}{suffix}'")
}

fn summary(command: &Commands) -> Option<[String; 3]> {
    use Commands::*;
    let (verb, object) = match command {
        Agent { .. } => return None,
        Connect(_)
        | Disconnect(_)
        | Guide { .. }
        | Team { .. }
        | Watchdog { .. }
        | Servers { .. }
        | Setup { .. }
        | Usage { .. }
        | Host { .. }
        | Companion { .. }
        | Serve { .. }
        | Ui { .. }
        | Mcp => return None,
        Vfs { action } => match action {
            VfsCmd::Read { path } => ("read", named("file", path)),
            VfsCmd::Write { path, .. } => ("write", named("file", path)),
            VfsCmd::Append { path, .. } => ("append", named("to file", path)),
            VfsCmd::Delete { path } => ("delete", named("file", path)),
            VfsCmd::List { path } => ("list", named("files in", path.as_deref().unwrap_or("/"))),
            VfsCmd::Glob { pattern } => ("list", named("files matching", pattern)),
            VfsCmd::Search { .. } => ("search", "files".into()),
            VfsCmd::Stat { path } => ("check", named("file details for", path)),
            VfsCmd::Diff { left, right } => (
                "compare",
                format!("{} {}", named("file", left), named("with", right)),
            ),
        },
        Snapshot { action } => match action {
            SnapCmd::Create { name } => (
                "save",
                name.as_deref()
                    .map_or_else(|| "a snapshot".into(), |n| named("snapshot", n)),
            ),
            SnapCmd::List => ("list", "snapshots".into()),
            SnapCmd::Diff { left, .. } => ("compare", named("snapshot", left)),
            SnapCmd::Rollback { id } => ("restore", named("snapshot", id)),
        },
        Run { wasm, wat, cmd, .. } => (
            "run",
            if wasm.is_some() || wat.is_some() {
                "a Wasm module".into()
            } else {
                cmd.first()
                    .and_then(|s| Path::new(s).file_name())
                    .and_then(|s| s.to_str())
                    .map_or_else(|| "a command".into(), |n| named("command", n))
            },
        ),
        Demo { .. } => ("run", "the demo".into()),
        Adapters { action } => match action.as_ref() {
            AdapterCmd::List => ("list", "adapters".into()),
            AdapterCmd::Set { name, .. } => ("configure", named("adapter", name)),
            AdapterCmd::Unset { name } => ("remove", named("adapter", name)),
            AdapterCmd::Run { tool, .. } => ("run", named("adapter", tool)),
        },
        Mounts { action } => match action {
            MountCmd::List => ("list", "mounts".into()),
            MountCmd::Add { alias, .. } => ("add", named("mount", alias)),
            MountCmd::Remove { alias } => ("remove", named("mount", alias)),
        },
        Bench { .. } => ("run", "benchmarks".into()),
        Skills { action } => match action {
            SkillCmd::List => ("list", "skills".into()),
            SkillCmd::Show { name } => ("show", named("skill", name)),
            SkillCmd::Add { .. } => ("add", "a skill".into()),
            SkillCmd::Remove { name } => ("remove", named("skill", name)),
            SkillCmd::Run { name, .. } => ("run", named("skill", name)),
            SkillCmd::Import { .. } => ("import", "skills".into()),
            SkillCmd::Export { name, .. } => (
                "export",
                name.as_deref()
                    .map_or_else(|| "skills".into(), |n| named("skill", n)),
            ),
        },
        Tools { action } => match action {
            ToolCmd::Catalog => ("list", "available tools".into()),
            ToolCmd::List => ("list", "installed tools".into()),
            ToolCmd::Install { names, .. } => (
                "install",
                names
                    .first()
                    .map_or_else(|| "tools".into(), |n| named("tool", n)),
            ),
            ToolCmd::Remove { name } => ("remove", named("tool", name)),
        },
        Update { check: true, .. } => ("check", "for updates".into()),
        Update { .. } => ("update", "OSminiAI".into()),
        Doctor { .. } => ("run", "diagnostics".into()),
        Browser { action } => match action {
            BrowserCmd::PageMap { target, .. } => (
                "map",
                reqwest::Url::parse(target)
                    .ok()
                    .and_then(|u| u.host_str().map(|h| named("page on", h)))
                    .unwrap_or_else(|| "a page".into()),
            ),
            BrowserCmd::Profiles { clear: true, .. } => ("clear", "browser profiles".into()),
            BrowserCmd::Profiles { .. } => ("list", "browser profiles".into()),
            BrowserCmd::Tabs { close: Some(_) } => ("close", "a browser tab".into()),
            BrowserCmd::Tabs { .. } => ("list", "browser tabs".into()),
            BrowserCmd::Daemon { action } => (
                match action {
                    DaemonCmd::Start => "start",
                    DaemonCmd::Stop => "stop",
                    DaemonCmd::Status => "check",
                    DaemonCmd::Auto { .. } => "configure",
                },
                "the browser daemon".into(),
            ),
        },
        Visual { action } => match action {
            VisualCmd::Diff { .. } => ("compare", "images".into()),
            VisualCmd::Check { image } => ("check", named("image", &image.to_string_lossy())),
        },
        Record { action } => match action {
            RecordCmd::Start => ("start", "recording".into()),
            RecordCmd::Stop => ("stop", "recording".into()),
            RecordCmd::Status => ("check", "recording status".into()),
            RecordCmd::Save { name, .. } => ("save", named("recording as skill", name)),
        },
        Ai { action } => match action {
            AiCmd::Status => ("check", "AI status".into()),
            AiCmd::Config { .. } => ("configure", "AI settings".into()),
            AiCmd::Summarize { .. } => ("summarize", "text".into()),
        },
    };
    let (present, past) = match verb {
        "run" => ("Running".into(), "Ran".into()),
        "write" => ("Writing".into(), "Wrote".into()),
        "read" => ("Reading".into(), "Read".into()),
        "map" => ("Mapping".into(), "Mapped".into()),
        "stop" => ("Stopping".into(), "Stopped".into()),
        "show" => ("Showing".into(), "Showed".into()),
        _ => {
            let mut stem = verb.trim_end_matches('e').to_owned();
            stem[..1].make_ascii_uppercase();
            (format!("{stem}ing"), format!("{stem}ed"))
        }
    };
    Some([
        format!("{present} {object}..."),
        format!("{past} {object}"),
        format!("Could not {verb} {object}"),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn messages(args: &str) -> Option<[String; 3]> {
        let cli = Cli::try_parse_from(args.split_whitespace()).unwrap();
        summary(cli.command.as_ref()?)
    }

    #[test]
    fn friendly_messages() {
        assert_eq!(
            messages("osminiai snapshot create before-edit").unwrap(),
            [
                "Saving snapshot 'before-edit'...",
                "Saved snapshot 'before-edit'",
                "Could not save snapshot 'before-edit'"
            ]
        );
        assert_eq!(
            messages("osminiai browser page-map https://user:pass@example.com/private?q=secret")
                .unwrap()[0],
            "Mapping page on 'example.com'..."
        );
        assert_eq!(
            messages("osminiai vfs append notes secret").unwrap()[0],
            "Appending to file 'notes'..."
        );
    }

    #[test]
    fn skip_rules() {
        for args in ["", " ui", " serve", " mcp", " companion status"] {
            assert!(messages(&format!("osminiai{args}")).is_none());
        }
        for flag in ["--help", "-h", "--version", "-V"] {
            assert!(disabled("", std::iter::once(flag.into())));
        }
        for value in ["1", "true"] {
            assert!(disabled(value, std::iter::empty()));
        }
        assert!(!disabled("", std::iter::once("--no-mini".into())));
    }
}
