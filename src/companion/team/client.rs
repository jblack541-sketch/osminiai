mod doctor;
mod health;
pub const EXIT_STUCK: i32 = 5;

use super::{context, web, Post, Upload, MAX};
use crate::{companion::discovery, host, transfer, usage_log, OsMiniError as E, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use clap::Subcommand;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    env, fs,
    io::Read,
    path::{Path, PathBuf},
    time::Duration,
};

#[derive(Debug, Subcommand)]
pub enum ContextAction {
    /// Turn context sharing on or off for this home
    Share {
        /// Whether bots can read the context box
        #[arg(value_parser = ["on", "off"])]
        state: String,
    },
    /// Choose which folders to include in the context box
    Folder {
        /// Add or remove a folder from the selection
        #[arg(value_parser = ["add", "remove"])]
        operation: String,
        /// Local folder path
        path: PathBuf,
    },
    /// Set or clear the context note
    Note {
        /// New note for the context box
        #[arg(required_unless_present = "clear")]
        text: Option<String>,
        /// Remove the current note
        #[arg(long, conflicts_with = "text")]
        clear: bool,
    },
    /// Preview local context even when sharing is off
    Show,
}

#[derive(Debug, Subcommand)]
pub enum Action {
    Run {
        #[arg(long)]
        task: String,
        #[arg(long)]
        bot: String,
        #[arg(long)]
        job_type: Option<String>,
        #[arg(long)]
        model: Option<String>,
        #[arg(long)]
        post: bool,
        #[arg(long)]
        pick_only: bool,
    },
    /// Diagnose the hub connection and retry queued posts
    Doctor {
        /// Ask the local dashboard to re-enable an already enabled, unhealthy tailnet helper
        #[arg(long)]
        fix: bool,
    },
    /// Read or configure the Team context box (available in v1.9.15)
    #[command(args_conflicts_with_subcommands = true)]
    Context {
        /// Skip unchanged context by passing the previous hash
        #[arg(long)]
        since: Option<String>,
        /// Search shared text files instead of reading the context box
        #[arg(long)]
        search: Option<String>,
        #[command(subcommand)]
        action: Option<ContextAction>,
    },
    /// Inspect or retry locally queued posts
    Outbox {
        #[command(subcommand)]
        action: OutboxAction,
    },
    /// Check an invitation and save a private Team connection
    Join {
        /// Private invitation code (prefer --code-stdin)
        #[arg(conflicts_with = "code_stdin")]
        code: Option<String>,
        /// Read the invitation code from standard input
        #[arg(long)]
        code_stdin: bool,
        /// Override the bot name in the invitation
        #[arg(long)]
        bot: Option<String>,
        /// HTTP proxy URL for the Team connection
        #[arg(long)]
        proxy: Option<String>,
        /// Replace an existing saved Team connection to another hub (creates a 0600 backup)
        #[arg(long)]
        replace: bool,
    },
    /// Enable the feed and print a private join command from the local dashboard
    Invite {
        /// Bot name to include in the invitation
        #[arg(long)]
        bot: String,
    },
    /// Save a Team hub URL and token without checking connectivity
    Connect {
        /// Hub URL (defaults to OSMINIAI_TEAM_URL)
        url: Option<String>,
        /// Team access token (prefer --token-stdin)
        #[arg(long, conflicts_with = "token_stdin")]
        token: Option<String>,
        /// Read the token from standard input
        #[arg(long)]
        token_stdin: bool,
        /// HTTP proxy URL for the Team connection
        #[arg(long)]
        proxy: Option<String>,
        /// Replace an existing saved Team connection to another hub (creates a 0600 backup)
        #[arg(long)]
        replace: bool,
    },
    /// Check the Team connection or look up a post
    Status {
        /// Check whether this message ID exists on the hub
        message_id: Option<String>,
    },
    /// List recent sent post IDs and times, newest first
    Sent {
        /// Maximum number of posts to list
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// Read routing (exit 3 when off), list every bot with bare --all, or
    /// configure the local dashboard with --set or --all on|off
    Route {
        /// Bot whose output routing to check or change
        #[arg(long)]
        bot: Option<String>,
        /// Turn routing on or off for this bot locally
        #[arg(long,value_parser=["on","off"])]
        set: Option<String>,
        /// List all routes, or pass on or off to change routing for all bots locally
        #[arg(long,num_args=0..=1,default_missing_value="list",value_parser=["list","on","off"],conflicts_with_all=["bot","set"])]
        all: Option<String>,
    },
    /// Send a Team update or queue it for retry on a temporary failure
    Post {
        /// Reuse this key on retries to avoid duplicate posts
        #[arg(long)]
        dedupe_key: Option<String>,
        /// Bot name to post under
        #[arg(long)]
        bot: Option<String>,
        /// Update text. Defaults to --question when omitted.
        #[arg(long)]
        doing: Option<String>,
        /// Mark the post as waiting on the user (shown as "Needs you" in Mini)
        #[arg(long)]
        needs_you: bool,
        /// The question or prompt to forward to Mini; implies --needs-you
        #[arg(long)]
        question: Option<String>,
        /// An answer the user can tap (repeat up to 12 times); implies --needs-you
        #[arg(long = "option")]
        option: Vec<String>,
        /// An approval prompt that must be answered in the bot's own chat; implies --needs-you
        #[arg(long)]
        approval: bool,
        /// Report whether the bot is using OSminiAI
        #[arg(long,value_parser=["yes","no"])]
        using_osminiai: Option<String>,
        /// Include a web link or upload a local file (repeatable)
        #[arg(long)]
        link: Vec<String>,
        /// ID of the inbox message this post answers
        #[arg(long)]
        reply_to: Option<String>,
        /// Accepted for compatibility; has no effect
        #[arg(long)]
        strict: bool,
    },
    /// Read and acknowledge new bot messages or manage Team history
    Inbox {
        #[command(subcommand)]
        action: Option<InboxAction>,
        /// List active posts and messages for all bots without acknowledging them
        #[arg(long, conflicts_with = "bot")]
        all: bool,
        /// Bot whose messages to read and acknowledge
        #[arg(long)]
        bot: Option<String>,
        /// Wait up to 120 seconds for messages (30 if no value is given)
        #[arg(long,num_args=0..=1,default_missing_value="30",default_value="0",value_parser=clap::value_parser!(u64).range(0..=120))]
        wait: u64,
    },
    /// Configure wakes locally or register a remote bot wake
    Wake {
        #[command(subcommand)]
        action: Wake,
    },
    /// Forget a bot, its posts and its inbox on the local dashboard only
    Remove {
        /// Bot name to forget
        #[arg(long)]
        bot: String,
    },
}
#[derive(Debug, Subcommand)]
pub enum Wake {
    /// Configure a webhook or command on the local dashboard
    Set {
        /// Bot to wake
        #[arg(long)]
        bot: String,
        /// Webhook URL to store for this bot
        #[arg(long,conflicts_with_all=["url_secret","command"])]
        url: Option<String>,
        /// Name of a stored secret containing the webhook URL
        #[arg(long, conflicts_with = "command")]
        url_secret: Option<String>,
        /// Webhook HTTP method: POST, PUT or PATCH
        #[arg(long, default_value = "POST")]
        method: String,
        /// Webhook authentication method
        #[arg(long,value_parser=["bearer","header","hmac"])]
        auth: Option<String>,
        /// Name of a stored authentication or signing secret
        #[arg(long)]
        secret: Option<String>,
        /// Read the secret from a file or - for standard input
        #[arg(long, conflicts_with_all=["secret","command"])]
        secret_file: Option<String>,
        /// Sign webhook requests with a Stripe-style signature
        #[arg(long,value_parser=["stripe"],conflicts_with_all=["auth","command"])]
        sign: Option<String>,
        /// Header name for header authentication or signatures
        #[arg(long)]
        header: Option<String>,
        /// Local executable followed by its arguments
        #[arg(long,num_args=1..,allow_hyphen_values=true)]
        command: Vec<String>,
        /// JSON string array or object with command and args
        #[arg(long, conflicts_with_all=["command","args_file","url","url_secret","method","auth","secret","secret_file","sign","header"])]
        command_json: Option<String>,
        /// UTF-8 command JSON or one argument per nonblank line, executable first
        #[arg(long, visible_alias="command-file", conflicts_with_all=["command","url","url_secret","method","auth","secret","secret_file","sign","header"])]
        args_file: Option<PathBuf>,
    },
    /// Remove a bot's local wake settings
    Clear {
        /// Bot whose wake settings to clear
        #[arg(long)]
        bot: String,
    },
    /// Show a bot's local wake settings
    Show {
        /// Bot whose wake settings to show
        #[arg(long)]
        bot: String,
    },
    /// Run a test wake from the local dashboard
    Test {
        /// Bot whose wake action to test
        #[arg(long)]
        bot: String,
    },
    /// Register or check a remote bot wake using the saved Team connection.
    /// States: ready (exit 0), waiting_approval (exit 2), not_set_up (exit 3), test_failed (exit 4); error (exit 1).
    /// Registering with --url exits 0 on success unless --test fails or is pending approval.
    Register {
        /// Bot name (defaults to OSMINIAI_BOT or the saved name)
        #[arg(long)]
        bot: Option<String>,
        /// Webhook URL to register; omit to check the existing wake
        #[arg(long)]
        url: Option<String>,
        /// Signature format for registration (default: stripe)
        #[arg(long, value_parser = ["stripe", "hmac"])]
        sign: Option<String>,
        /// Read an existing signing secret from a file or - for standard input
        #[arg(long, conflicts_with = "save_secret")]
        secret_file: Option<String>,
        /// Save a newly generated signing secret to this private file
        #[arg(long, conflicts_with = "secret_file")]
        save_secret: Option<PathBuf>,
        /// Send a test wake if approved
        #[arg(long)]
        test: bool,
    },
}

#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum CommandInput {
    Array(Vec<String>),
    Object { command: String, args: Vec<String> },
}
fn wake_command(raw: &str, file: bool) -> Result<Vec<String>> {
    let raw = raw.trim_start_matches('\u{feff}');
    let argv = if file && !raw.trim_start().starts_with(['[', '{', '"']) {
        raw.lines()
            .filter(|s| !s.trim().is_empty())
            .map(String::from)
            .collect()
    } else {
        let input = serde_json::from_str(raw).map_err(|e| {
            E::msg(format!(
                "Invalid wake command JSON: expected a string array or object with command and args ({e})"
            ))
        })?;
        match input {
            CommandInput::Array(a) => a,
            CommandInput::Object { command, args } => {
                std::iter::once(command).chain(args).collect()
            }
        }
    };
    if argv.first().is_none_or(|v| v.trim().is_empty())
        || argv.len() > 64
        || argv.iter().any(|s| s.contains('\0'))
    {
        return Err(E::msg(
            "Wake command requires a nonempty executable and at most 64 strings without NUL",
        ));
    }
    Ok(argv)
}
impl Wake {
    fn body(self) -> Result<Value> {
        Ok(match self {
            Self::Clear { bot } => json!({"op":"clear","bot":bot}),
            Self::Show { bot } => json!({"op":"show","bot":bot}),
            Self::Test { bot } => json!({"op":"test","bot":bot}),
            Self::Register { .. } => {
                return Err(E::msg("Wake register uses the remote Team endpoint"))
            }
            Self::Set {
                bot,
                url,
                url_secret,
                method,
                auth,
                secret,
                secret_file,
                sign,
                header,
                command,
                command_json,
                args_file,
            } => {
                let command = if let Some(raw) = command_json {
                    wake_command(&raw, false)?
                } else if let Some(path) = args_file {
                    let raw = fs::read_to_string(&path).map_err(|e| {
                        E::msg(format!("Cannot read --args-file {}: {e}", path.display()))
                    })?;
                    wake_command(&raw, true)?
                } else {
                    if command.iter().any(|arg| {
                        matches!(
                            arg.split('=').next(),
                            Some("--args-file" | "--command-file" | "--command-json")
                        )
                    }) {
                        return Err(E::msg(
                            "Cannot combine --command with --args-file or --command-json",
                        ));
                    }
                    command
                };
                let auth = sign.or(auth);
                let mut a = json!({"kind":"webhook","url_secret":url_secret,"method":method,"auth":auth,"secret":secret,"header":header});
                if let Some(path) = secret_file {
                    let mut value = String::new();
                    if path == "-" {
                        std::io::stdin().read_line(&mut value)?;
                    } else {
                        value = fs::read_to_string(path)?;
                    }
                    a["secret_value"] = json!(value
                        .trim_start_matches('\u{feff}')
                        .trim_end_matches(['\r', '\n']));
                }
                if !command.is_empty() {
                    a = json!({"kind":"command","argv":command})
                } else if let Some(url) = url {
                    a["url"] = json!(url)
                }
                json!({"op":"set","bot":bot,"action":a})
            }
        })
    }
}
#[derive(Clone, Default, Serialize, Deserialize)]
struct Connection {
    #[serde(skip)]
    home: PathBuf,
    #[serde(skip)]
    dashboard: bool,
    #[serde(skip)]
    host: bool,
    bot: Option<String>,
    url: String,
    token: String,
    proxy: Option<String>,
}
fn var(key: &str) -> Option<String> {
    env::var(format!("OSMINIAI_TEAM_{key}"))
        .ok()
        .filter(|v| !v.is_empty())
}
pub(crate) fn credentials_dir(home: &Path) -> PathBuf {
    discovery::user_dir()
        .unwrap_or_else(|| home.to_owned())
        .join("team-client")
}
fn bot_name(bot: Option<String>, saved: Option<String>) -> Result<String> {
    bot.or_else(|| env::var("OSMINIAI_BOT").ok())
        .or(saved)
        .filter(|s| super::valid_bot(s))
        .ok_or_else(|| E::msg("Set --bot or OSMINIAI_BOT"))
}
fn client(url: &str, proxy: Option<&str>, seconds: u64) -> Result<reqwest::Client> {
    let url = web(url).ok_or_else(|| E::msg("Invalid Team URL"))?;
    let mut builder = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(4))
        .timeout(Duration::from_secs(seconds))
        .redirect(reqwest::redirect::Policy::none());
    let host = url.host_str().unwrap_or_default().trim_matches(['[', ']']);
    if host.trim_end_matches('.') == "localhost"
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
    {
        builder = builder.no_proxy();
    } else if let Some(proxy) = proxy {
        if !proxy.starts_with("http://") {
            return Err(E::msg("Expected an HTTP proxy"));
        }
        builder = builder.proxy(reqwest::Proxy::all(proxy).map_err(|_| E::msg("Invalid proxy"))?);
    } else {
        let keys = if url.scheme() == "https" {
            ["HTTPS_PROXY", "https_proxy"]
        } else {
            ["HTTP_PROXY", "http_proxy"]
        };
        if let Some(p) = keys
            .into_iter()
            .chain(["ALL_PROXY", "all_proxy"])
            .filter_map(|k| env::var(k).ok())
            .find(|p| !p.is_empty())
        {
            builder = builder.proxy(
                reqwest::Proxy::all(p)
                    .map_err(|_| E::msg("Invalid environment proxy"))?
                    .no_proxy(reqwest::NoProxy::from_env()),
            );
        }
    }
    builder
        .build()
        .map_err(|_| E::msg("Cannot start HTTP client"))
}

#[derive(Debug)]
struct Failure {
    missing_post: bool,
    message: String,
    transient: bool,
    status: u16,
    attempts: u32,
}
impl Failure {
    fn permanent(message: impl Into<String>) -> Self {
        Self {
            missing_post: false,
            message: message.into(),
            transient: false,
            status: 0,
            attempts: 1,
        }
    }
    fn network(e: reqwest::Error) -> Self {
        use std::error::Error;
        let e = e.without_url();
        let mut message = e.to_string();
        let mut source = e.source();
        while let Some(cause) = source {
            message.push_str(&format!(": {cause}"));
            source = cause.source();
        }
        Self {
            transient: !e.is_builder()
                && (e.is_connect()
                    || e.is_timeout()
                    || e.is_request()
                    || e.is_body()
                    || e.is_decode()),
            ..Self::permanent(message)
        }
    }
}
impl From<Failure> for E {
    fn from(f: Failure) -> Self {
        E::msg(f.message)
    }
}

async fn response(req: reqwest::RequestBuilder) -> std::result::Result<Value, Failure> {
    let res = req.send().await.map_err(Failure::network)?;
    decode_response(res).await
}

async fn decode_response(res: reqwest::Response) -> std::result::Result<Value, Failure> {
    let status = res.status();
    if !status.is_success() {
        let code = status.as_u16();
        let mut res = res;
        let mut bytes = Vec::new();
        while let Ok(Some(chunk)) = res.chunk().await {
            bytes.extend_from_slice(&chunk[..chunk.len().min(16384 - bytes.len())]);
            if bytes.len() == 16384 {
                break;
            }
        }
        let raw = String::from_utf8_lossy(&bytes);
        let parsed = serde_json::from_str::<Value>(&raw).ok();
        let reason = parsed
            .as_ref()
            .and_then(|v| v["error"].as_str().or_else(|| v["message"].as_str()))
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&raw);
        let body: String = reason
            .trim()
            .chars()
            .filter(|c| !c.is_control() || c.is_whitespace())
            .take(1000)
            .collect();
        return Err(Failure {
            status: code,
            transient: matches!(code, 408 | 429 | 500..=599),
            ..Failure::permanent(format!("Team request failed ({status}): {body}"))
        });
    }
    let bytes = res.bytes().await.map_err(Failure::network)?;
    serde_json::from_slice(&bytes)
        .map_err(|e| Failure::permanent(format!("Invalid Team response: {e}")))
}
fn budget() -> Duration {
    Duration::from_millis(
        var("RETRY_MS")
            .and_then(|s| s.parse::<i64>().ok())
            .unwrap_or(30000)
            .clamp(0, 120000) as u64,
    )
}
impl Connection {
    fn origin(&self) -> String {
        web(&self.url)
            .map(|u| u.origin().ascii_serialization())
            .unwrap_or_default()
    }
    fn log(&self, route: &str, f: &Failure) -> std::io::Result<()> {
        use std::io::Write;
        fs::create_dir_all(&self.home)?;
        let mut file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.home.join("team-client.log"))?;
        let row = json!({"time":chrono::Utc::now(),"route":route,"attempt":f.attempts,"transient":f.transient,"error":f.message,"host":self.origin()});
        file.write_all(format!("{row}\n").as_bytes())
    }
    fn sanitize(&self, failure: &mut Failure) {
        if !self.token.is_empty() {
            failure.message = failure.message.replace(&self.token, "[redacted]")
        }
        let lower = failure.message.to_ascii_lowercase();
        if let Some(i) = ["authorization", "bearer ", "\"token\"", "access_token"]
            .iter()
            .filter_map(|s| lower.find(s))
            .min()
        {
            failure.message.truncate(i);
            failure.message.push_str("[redacted]")
        }
        if !failure.missing_post {
            failure.message = failure.message.chars().take(200).collect();
        }
    }
    fn validate(&self) -> Result<()> {
        if (!self.dashboard && self.token.trim().is_empty())
            || web(&self.url)
                .is_none_or(|u| u.path() != "/" || u.query().is_some() || u.fragment().is_some())
        {
            return Err(E::msg("Connect first with a Team address and token"));
        }
        Ok(())
    }
    async fn request(&self, route: &str, body: &impl Serialize, wait: u64) -> Result<Value> {
        let mut limit = budget();
        if route == "inbox" && wait > 0 {
            limit = limit.min(Duration::from_secs(wait))
        }
        Ok(self
            .call(route, Some(serde_json::to_value(body)?), wait, limit)
            .await?)
    }
    async fn call(
        &self,
        route: &str,
        body: Option<Value>,
        wait: u64,
        limit: Duration,
    ) -> std::result::Result<Value, Failure> {
        self.call_with_query(route, body, wait, limit, &[]).await
    }
    fn missing_post(&self) -> Failure {
        let config = if self.dashboard {
            "desktop.json (desktop UI)"
        } else if self.host {
            "companion.json / team/history.json"
        } else if var("URL").is_some() {
            "OSMINIAI_TEAM_URL"
        } else {
            "team-client/connection.json"
        };
        let fix = if self.host {
            "Open or update OSminiAI on the host."
        } else {
            "Check the Team address or re-join the Team."
        };
        // Only this locally generated diagnostic can exceed the response text limit.
        Failure {
            missing_post: true,
            status: 404,
            ..Failure::permanent(format!(
                "404: Team posting is unavailable at {}/api/team/post. Config: {config}. Home: {}. {fix} To select another home, use osminiai --home \"<data folder>\" team ...",
                self.origin(), self.home.display()
            ))
        }
    }

    // Even on older hosts Axum rejects {} before entering the handler:
    // Post requires bot and doing. Never send a valid message as a probe.
    async fn probe_post(&self, http: &reqwest::Client) -> std::result::Result<(), Failure> {
        let mut req = http.post(format!("{}/api/team/post", self.origin()));
        if !self.dashboard {
            req = req.bearer_auth(&self.token);
        }
        let res = req
            .json(&json!({}))
            .send()
            .await
            .map_err(Failure::network)?;
        match res.status().as_u16() {
            422 => Ok(()),
            404 => Err(self.missing_post()),
            status => Err(Failure {
                status,
                ..Failure::permanent(format!("Cannot verify Team posting at {} (HTTP {status}). Check the Team URL and access.", self.origin()))
            }),
        }
    }

    async fn check_posting(&self, body: Value) -> std::result::Result<Value, Failure> {
        let v = self.call("check", Some(body), 0, budget()).await?;
        if v["ok"] != true {
            return Err(Failure::permanent("Team check failed"));
        }
        let http = client(&self.url, self.proxy.as_deref(), 10)
            .map_err(|e| Failure::permanent(e.to_string()))?;
        self.probe_post(&http).await.map_err(|mut f| {
            self.sanitize(&mut f);
            let _ = self.log("post", &f);
            f
        })?;
        Ok(v)
    }

    async fn call_with_query(
        &self,
        route: &str,
        body: Option<Value>,
        wait: u64,
        limit: Duration,
        query: &[(&str, Option<String>)],
    ) -> std::result::Result<Value, Failure> {
        let start = std::time::Instant::now();
        let http = self
            .validate()
            .and_then(|_| client(&self.url, self.proxy.as_deref(), (wait + 8).max(10)))
            .map_err(|e| {
                let f = Failure::permanent(e.to_string());
                let _ = self.log(route, &f);
                f
            })?;
        let url = format!("{}/api/team/{route}", self.url.trim_end_matches('/'));
        let mut delay = Duration::from_millis(500);
        let mut attempt = 0;
        loop {
            attempt += 1;
            let mut req = match &body {
                Some(b) => http.post(&url).json(b),
                None if query.is_empty() => http.get(&url),
                None => http.get(&url).query(query),
            };
            if !self.dashboard {
                req = req.bearer_auth(&self.token)
            }
            let mut failure = match response(req).await {
                Ok(v) => return Ok(v),
                Err(f) => f,
            };
            if route == "post" && failure.status == 404 {
                failure = self.missing_post();
            }
            failure.attempts = attempt;
            self.sanitize(&mut failure);
            let _ = self.log(route, &failure);
            let left = limit.saturating_sub(start.elapsed());
            if !failure.transient || left.is_zero() {
                return Err(failure);
            }
            tokio::time::sleep(delay.min(left)).await;
            delay = (delay * 2).min(Duration::from_secs(6));
        }
    }
}
fn attach(p: &mut Post, links: Vec<String>) -> Result<()> {
    if links.len() > 12 {
        return Err(E::msg("Use at most 12 links and files per post"));
    }
    let mut left = MAX;
    for v in links {
        if web(&v).is_some() {
            p.links.push(v);
            continue;
        }
        let path = Path::new(&v);
        if v.starts_with("//")
            || v.starts_with("\\\\")
            || (v.contains(':')
                && !(cfg!(windows) && path.is_absolute() && v.as_bytes().get(1) == Some(&b':')))
            || !path.is_file()
        {
            return Err(E::msg("Use an HTTP(S) link or regular local file"));
        }
        let mut data = vec![];
        fs::File::open(path)?
            .take(left as u64 + 1)
            .read_to_end(&mut data)?;
        transfer::check(data.len(), left)?;
        left -= data.len();
        p.files.push(Upload {
            name: path.file_name().unwrap().to_string_lossy().into(),
            data: STANDARD.encode(data),
        });
    }
    Ok(())
}
fn require_owner() -> Result<()> {
    if env::var_os(crate::native::AGENT_MARKER).is_some() {
        return Err(E::msg("Local dashboard access required"));
    }
    Ok(())
}

// A user-level discovery copy may describe another workspace. Older records
// written directly in the workspace have no home field.
fn desktop_record(home: &Path) -> Value {
    let record: Value = fs::read(home.join("desktop.json"))
        .ok()
        .and_then(|v| serde_json::from_slice(&v).ok())
        .unwrap_or_default();
    if let Some(path) = record["home"].as_str() {
        if Path::new(path) != home
            && !home.canonicalize().is_ok_and(|p| Path::new(path).canonicalize().ok() == Some(p))
        {
            return Value::Null;
        }
    }
    record
}

fn dashboard_url(home: &Path) -> Result<String> {
    desktop_record(home)["url"]
        .as_str()
        .and_then(discovery::local_url)
        .map(|url| url.origin().ascii_serialization())
        .ok_or_else(|| E::msg("Open OSminiAI for the selected home first"))
}

async fn local(home: PathBuf, body: Value) -> Result<Value> {
    require_owner()?;
    let url = dashboard_url(&home)?;
    let route = match body["op"].as_str() {
        Some("route") => "route",
        Some("invite") => "invite",
        _ => "wake",
    };
    Connection {
        home,
        url,
        dashboard: true,
        ..Default::default()
    }
    .request(route, &body, 0)
    .await
}
// The receiver cannot recognize secrets that exist only on this machine.
fn redact(p: &mut Post, store: &crate::secrets::Store) -> Result<()> {
    p.doing = store.text(&p.doing);
    p.question = p.question.as_deref().map(|q| store.text(q));
    for o in &mut p.options {
        *o = store.text(o);
    }
    let names = p.files.iter().map(|f| &f.name);
    if std::iter::once(&p.bot)
        .chain(&p.reply_to)
        .chain(&p.links)
        .chain(names)
        .any(|s| store.text(s) != *s)
    {
        return Err(E::msg(
            "A bot name, reply id, link or file name contains a saved secret",
        ));
    }
    Ok(())
}
/// Build the text and "needs you" fields of a post from the CLI flags.
fn prompt(
    doing: Option<String>,
    needs_you: bool,
    question: Option<String>,
    options: Vec<String>,
    approval: bool,
) -> Result<Post> {
    let question = question.filter(|q| !q.trim().is_empty());
    if options.len() > super::OPTIONS {
        return Err(E::msg("Use at most 12 --option values"));
    }
    if options.iter().any(|o| o.trim().is_empty()) {
        return Err(E::msg("Empty --option"));
    }
    let doing = doing
        .filter(|d| !d.trim().is_empty())
        .or_else(|| question.clone())
        .ok_or_else(|| E::msg("Set --doing or --question"))?;
    let needs_you = needs_you || approval || question.is_some() || !options.is_empty();
    Ok(Post {
        doing,
        needs_you,
        question,
        options,
        needs_you_kind: needs_you.then(|| if approval { "approval" } else { "question" }.into()),
        ..Default::default()
    })
}
#[derive(Deserialize)]
struct Invite {
    urls: Vec<String>,
    token: String,
    bot: String,
}
struct ParsedInvite {
    urls: Vec<String>,
    hubs: Vec<String>,
    display_hub: String,
    token: String,
    bot: String,
    proxy: Option<String>,
}
enum SavedConnection {
    Missing,
    Valid { hub: String, proxy: Option<String> },
    Invalid,
}
fn normalize_hub_url(raw: &str) -> Option<String> {
    let u = web(raw.trim())?;
    if u.path() != "/" || u.query().is_some() || u.fragment().is_some() {
        return None;
    }
    Some(u.origin().ascii_serialization())
}
fn inspect_saved_connection(path: &Path) -> SavedConnection {
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return SavedConnection::Missing,
        Err(_) => return SavedConnection::Invalid,
        Ok(meta) if !meta.is_file() => return SavedConnection::Invalid,
        Ok(_) => {}
    }
    let Ok(bytes) = fs::read(path) else {
        return SavedConnection::Invalid;
    };
    let Ok(saved) = serde_json::from_slice::<Connection>(&bytes) else {
        return SavedConnection::Invalid;
    };
    if saved.token.trim().is_empty() {
        return SavedConnection::Invalid;
    }
    match normalize_hub_url(&saved.url) {
        Some(hub) => SavedConnection::Valid {
            hub,
            proxy: saved.proxy,
        },
        None => SavedConnection::Invalid,
    }
}
fn refuse_hub_change(existing_hub: &str, requested_hub: &str) -> E {
    E::msg(format!(
        "this computer user already has a saved Team connection to {existing_hub}, shared by the bots on this computer; nothing was changed; to switch every bot to the new hub {requested_hub}, run the same command again with --replace"
    ))
}
fn refuse_unreadable_connection(path: &Path, requested_hub: &str) -> E {
    E::msg(format!(
        "this computer user already has a saved Team connection at {} that is unreadable or damaged, shared by the bots on this computer; nothing was changed; to back it up and switch every bot to the new hub {requested_hub}, run the same command again with --replace",
        path.display()
    ))
}
fn ensure_credentials_dir(dir: &Path) -> Result<()> {
    if let Some(parent) = dir.parent().filter(|p| !p.as_os_str().is_empty()) {
        if !parent.try_exists()? {
            fs::create_dir_all(parent)?;
        }
    }
    if !dir.try_exists()? {
        crate::adapters::login::private(dir)?;
    } else {
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS;
            // Only this dedicated credential directory needs existing-directory
            // hardening; shared login::private callers retain their old behavior.
            let directory = fs::OpenOptions::new()
                .access_mode(0x0006_0000) // WRITE_DAC | READ_CONTROL
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
                .open(dir)
                .map_err(|e| {
                    E::msg(format!(
                        "Cannot open Team credentials directory for WRITE_DAC | READ_CONTROL: {e}"
                    ))
                })?;
            crate::adapters::login::private_windows_handle(&directory, true)?;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(dir)?.permissions().mode();
            if mode & 0o077 != 0 {
                fs::set_permissions(dir, fs::Permissions::from_mode(mode & 0o700))?;
            }
        }
    }
    Ok(())
}
fn lock_credentials(dir: &Path) -> Result<fs::File> {
    ensure_credentials_dir(dir)?;
    let lock_path = dir.join("connection.lock");
    let mut opts = fs::OpenOptions::new();
    opts.create(true).truncate(false).read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let file = opts.open(&lock_path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = file.set_permissions(fs::Permissions::from_mode(0o600));
    }
    file.lock()?;
    Ok(file)
}
fn private_credential_tmp(dir: &Path) -> Result<tempfile::NamedTempFile> {
    #[cfg(windows)]
    {
        use std::os::windows::{ffi::OsStrExt, io::FromRawHandle};
        use windows_sys::Win32::{
            Foundation::{LocalFree, INVALID_HANDLE_VALUE},
            Security::{
                Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW,
                SECURITY_ATTRIBUTES,
            },
            Storage::FileSystem::{
                CreateFileW, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_READ,
                FILE_GENERIC_WRITE, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
            },
        };
        // Supply the protected DACL at creation: inherited child permissions may
        // deny WRITE_DAC even on a newly created handle. No later ACL change or
        // broad-access fallback is needed, and no bytes precede the private ACL.
        let sddl: Vec<_> = "D:P(A;;FA;;;OW)(A;;FA;;;SY)\0".encode_utf16().collect();
        unsafe {
            let mut sa = SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: std::ptr::null_mut(),
                bInheritHandle: 0,
            };
            if ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                1,
                &mut sa.lpSecurityDescriptor,
                std::ptr::null_mut(),
            ) == 0
            {
                return Err(E::msg(format!(
                    "Cannot build credential staging ACL: {}",
                    std::io::Error::last_os_error()
                )));
            }
            let result = tempfile::Builder::new().make_in(dir, |path| {
                let mut name: Vec<_> = path.as_os_str().encode_wide().collect();
                if name.contains(&0) {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidInput,
                        "credential staging path contains NUL",
                    ));
                }
                name.push(0);
                let handle = CreateFileW(
                    name.as_ptr(),
                    FILE_GENERIC_READ | FILE_GENERIC_WRITE,
                    FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                    &sa,
                    CREATE_NEW,
                    FILE_ATTRIBUTE_NORMAL,
                    std::ptr::null_mut(),
                );
                if handle == INVALID_HANDLE_VALUE {
                    Err(std::io::Error::last_os_error())
                } else {
                    // Transfer sole handle ownership to File/tempfile. Sharing
                    // permits tempfile's rename/delete cleanup while it is open.
                    Ok(fs::File::from_raw_handle(handle))
                }
            });
            LocalFree(sa.lpSecurityDescriptor);
            result.map_err(|e| {
                E::msg(format!("Cannot create private credential staging file: {e}"))
            })
        }
    }
    #[cfg(unix)]
    {
        let tmp = tempfile::NamedTempFile::new_in(dir)?;
        use std::os::unix::fs::PermissionsExt;
        tmp.as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))?;
        Ok(tmp)
    }
}
fn prepare_private_connection_tmp(dir: &Path, c: &Connection) -> Result<tempfile::NamedTempFile> {
    use std::io::Write;
    let mut tmp = private_credential_tmp(dir)?;
    tmp.write_all(&serde_json::to_vec_pretty(c)?)?;
    tmp.as_file().sync_all()?;
    Ok(tmp)
}
fn save_private_connection(path: &Path, c: &Connection) -> Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    let tmp = prepare_private_connection_tmp(dir, c)?;
    tmp.persist(path).map_err(|e| e.error)?;
    Ok(())
}
fn unique_backup_candidate(path: &Path, ts: &str, pid: u32, seq: u32) -> PathBuf {
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("connection.json");
    let backup_name = if seq == 0 {
        format!("{file_name}.bak-{ts}-{pid}")
    } else {
        format!("{file_name}.bak-{ts}-{pid}-{seq}")
    };
    path.with_file_name(backup_name)
}
fn replace_with_backup(path: &Path, c: &Connection) -> Result<PathBuf> {
    use std::io::Write;
    let dir = path.parent().unwrap_or(Path::new("."));
    let meta = fs::symlink_metadata(path)
        .map_err(|e| E::msg(format!("Cannot inspect existing Team connection for backup: {e}")))?;
    if !meta.is_file() {
        return Err(E::msg(format!(
            "Cannot back up {}: not a regular file",
            path.display()
        )));
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        let existing = fs::OpenOptions::new()
            .access_mode(0x0006_0000) // WRITE_DAC | READ_CONTROL
            .open(path)
            .map_err(|e| {
                E::msg(format!(
                    "Cannot open existing Team connection for WRITE_DAC | READ_CONTROL: {e}"
                ))
            })?;
        crate::adapters::login::private_windows_handle(&existing, false)?;
    }
    let ts = chrono::Utc::now().format("%Y%m%dT%H%M%SZ").to_string();
    let pid = std::process::id();
    match fs::read(path) {
        Ok(exact_bytes) => {
            let mut tmp = private_credential_tmp(dir)
                .map_err(|e| E::msg(format!("Cannot create Team connection backup: {e}")))?;
            tmp.write_all(&exact_bytes)
                .map_err(|e| E::msg(format!("Cannot write Team connection backup: {e}")))?;
            tmp.as_file()
                .sync_all()
                .map_err(|e| E::msg(format!("Cannot sync Team connection backup: {e}")))?;
            let mut backup_path = None;
            let mut cur = tmp;
            for seq in 0..10_000 {
                let candidate = unique_backup_candidate(path, &ts, pid, seq);
                match cur.persist_noclobber(&candidate) {
                    Ok(_) => {
                        backup_path = Some(candidate);
                        break;
                    }
                    Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => {
                        cur = e.file;
                    }
                    Err(e) => {
                        return Err(E::msg(format!(
                            "Cannot save Team connection backup: {}",
                            e.error
                        )))
                    }
                }
            }
            let backup_path = backup_path
                .ok_or_else(|| E::msg("Cannot allocate a unique Team connection backup file"))?;
            save_private_connection(path, c)?;
            Ok(backup_path)
        }
        Err(read_err) => {
            let new_tmp = prepare_private_connection_tmp(dir, c).map_err(|e| {
                E::msg(format!(
                    "Cannot stage new Team connection before backing up unreadable file ({read_err}): {e}"
                ))
            })?;
            let mut backup_path = None;
            for seq in 0..10_000 {
                let candidate = unique_backup_candidate(path, &ts, pid, seq);
                match fs::hard_link(path, &candidate) {
                    Ok(()) => {
                        backup_path = Some(candidate);
                        break;
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(e) => {
                        return Err(E::msg(format!(
                            "Cannot back up unreadable Team connection ({read_err}): {e}"
                        )))
                    }
                }
            }
            let backup_path = backup_path
                .ok_or_else(|| E::msg("Cannot allocate a unique Team connection backup file"))?;
            if let Err(e) = new_tmp.persist(path) {
                let _ = fs::remove_file(&backup_path);
                return Err(e.error.into());
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&backup_path, fs::Permissions::from_mode(0o600))?;
            }
            Ok(backup_path)
        }
    }
}
fn commit_connection(
    path: &Path,
    c: &Connection,
    allowed_same_hubs: &[String],
    requested_hub: &str,
    replace: bool,
) -> Result<Option<PathBuf>> {
    let dir = path.parent().unwrap();
    if !replace {
        match inspect_saved_connection(path) {
            SavedConnection::Missing => {}
            SavedConnection::Invalid => return Err(refuse_unreadable_connection(path, requested_hub)),
            SavedConnection::Valid { hub, .. } => {
                if !allowed_same_hubs.iter().any(|h| h == &hub) {
                    return Err(refuse_hub_change(&hub, requested_hub));
                }
            }
        }
    }
    let _lock = lock_credentials(dir)?;
    match inspect_saved_connection(path) {
        SavedConnection::Missing => {
            save_private_connection(path, c)?;
            Ok(None)
        }
        SavedConnection::Invalid => {
            if !replace {
                return Err(refuse_unreadable_connection(path, requested_hub));
            }
            Ok(Some(replace_with_backup(path, c)?))
        }
        SavedConnection::Valid { hub, .. } => {
            if replace {
                Ok(Some(replace_with_backup(path, c)?))
            } else if allowed_same_hubs.iter().any(|h| h == &hub) {
                save_private_connection(path, c)?;
                Ok(None)
            } else {
                Err(refuse_hub_change(&hub, requested_hub))
            }
        }
    }
}
/// Windows PowerShell can prefix piped text with a byte order mark.
fn clean(input: &str) -> &str {
    input.trim_matches(|c: char| c == '\u{feff}' || c.is_whitespace())
}
fn parse_invite(code: &str, bot: Option<String>, proxy: Option<String>) -> Result<ParsedInvite> {
    let bad = || E::msg("Invalid Team join code");
    if code.len() > 65536 {
        return Err(bad());
    }
    let data = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(code.strip_prefix("osm1.").ok_or_else(bad)?)
        .map_err(|_| bad())?;
    let invite: Invite = serde_json::from_slice(&data).map_err(|_| bad())?;
    let name = bot.unwrap_or(invite.bot);
    if !super::valid_bot(&name) || invite.urls.is_empty() || invite.urls.len() > 12 {
        return Err(bad());
    }
    let proxy = proxy.or_else(|| var("PROXY"));
    let mut hubs = Vec::new();
    for url in &invite.urls {
        let c = Connection {
            home: PathBuf::new(),
            dashboard: false,
            host: false,
            url: url.clone(),
            token: invite.token.clone(),
            bot: Some(name.clone()),
            proxy: proxy.clone(),
        };
        c.validate().map_err(|_| bad())?;
        let norm = normalize_hub_url(url).ok_or_else(bad)?;
        if !hubs.contains(&norm) {
            hubs.push(norm);
        }
    }
    let display_hub = hubs
        .iter()
        .find(|h| !h.ends_with(":0"))
        .or_else(|| hubs.first())
        .cloned()
        .ok_or_else(bad)?;
    Ok(ParsedInvite {
        urls: invite.urls,
        hubs,
        display_hub,
        token: invite.token,
        bot: name,
        proxy,
    })
}
fn candidates_for_url(
    home: &Path,
    parsed: &ParsedInvite,
    url: &str,
    extra_proxy: Option<&str>,
) -> (Connection, Vec<Connection>) {
    let c = Connection {
        home: home.to_owned(),
        dashboard: false,
        host: false,
        url: url.to_owned(),
        token: parsed.token.clone(),
        bot: Some(parsed.bot.clone()),
        proxy: parsed.proxy.clone(),
    };
    let mut fallback = Vec::new();
    if parsed.proxy.is_none() {
        let mut proxies = Vec::new();
        if let Some(sp) = extra_proxy {
            if sp.starts_with("http://") {
                proxies.push(sp.to_owned());
            }
        }
        if web(&c.url)
            .and_then(|u| u.host_str()?.parse().ok())
            .is_some_and(super::super::remote::is_tailscale)
        {
            for p in ["HTTPS_PROXY", "HTTP_PROXY", "ALL_PROXY"]
                .into_iter()
                .filter_map(|k| env::var(k).ok())
                .chain(["http://127.0.0.1:1055".into()])
            {
                if p.starts_with("http://") && !proxies.contains(&p) {
                    proxies.push(p);
                }
            }
        }
        for p in proxies {
            fallback.push(Connection {
                proxy: Some(p),
                ..c.clone()
            });
        }
    }
    (c, fallback)
}
async fn join_connect(
    home: &Path,
    parsed: &ParsedInvite,
    preferred: Option<(&str, Option<&str>)>,
) -> Result<(Connection, Value, bool)> {
    let mut pref_attempts = Vec::new();
    let mut pref_fallback = Vec::new();
    let mut other_attempts = Vec::new();
    let mut other_fallback = Vec::new();

    for url in &parsed.urls {
        let norm = normalize_hub_url(url);
        if let Some((pref_hub, saved_proxy)) = preferred {
            if norm.as_deref() == Some(pref_hub) {
                let (c, fb) = candidates_for_url(home, parsed, url, saved_proxy);
                pref_attempts.push(c);
                pref_fallback.extend(fb);
                continue;
            }
        }
        let (c, fb) = candidates_for_url(home, parsed, url, None);
        other_attempts.push(c);
        other_fallback.extend(fb);
    }

    let mut pref_retry = Vec::new();
    let mut other_retry = Vec::new();
    let mut pref_auth_rejected = false;
    let mut last = E::msg("Team code revoked");

    for c in pref_attempts.into_iter().chain(pref_fallback) {
        match c
            .call("check", Some(json!({"bot": parsed.bot})), 0, Duration::ZERO)
            .await
        {
            Ok(v) if v["ok"] == true => return Ok((c, v, false)),
            Ok(_) => {
                pref_auth_rejected = true;
                last = E::msg("Team code revoked");
            }
            Err(f) => {
                if matches!(f.status, 401 | 403) {
                    pref_auth_rejected = true;
                }
                if f.transient {
                    pref_retry.push(c);
                }
                last = f.into();
            }
        }
    }

    // Try every advertised address before spending the retry window on one.
    for c in other_attempts.into_iter().chain(other_fallback) {
        match c
            .call("check", Some(json!({"bot": parsed.bot})), 0, Duration::ZERO)
            .await
        {
            Ok(v) if v["ok"] == true => return Ok((c, v, pref_auth_rejected)),
            Ok(_) => last = E::msg("Team code revoked"),
            Err(f) => {
                if f.transient {
                    other_retry.push(c);
                }
                last = f.into();
            }
        }
    }

    let limit = budget();
    let start = std::time::Instant::now();
    for (is_pref, c) in pref_retry
        .into_iter()
        .map(|c| (true, c))
        .chain(other_retry.into_iter().map(|c| (false, c)))
    {
        let remaining = limit.saturating_sub(start.elapsed());
        if remaining.is_zero() {
            break;
        }
        match c
            .call("check", Some(json!({"bot": parsed.bot})), 0, remaining)
            .await
        {
            Ok(v) if v["ok"] == true => {
                return Ok((c, v, if is_pref { false } else { pref_auth_rejected }))
            }
            Ok(_) => {
                if is_pref {
                    pref_auth_rejected = true;
                }
                last = E::msg("Team code revoked");
            }
            Err(f) => {
                if is_pref && matches!(f.status, 401 | 403) {
                    pref_auth_rejected = true;
                }
                last = f.into();
            }
        }
    }
    Err(last)
}
#[derive(Debug, Subcommand)]
pub enum InboxAction {
    /// Archive active posts and messages and save a local JSONL copy
    Clear {
        /// Archive only this bot's history
        #[arg(long)]
        bot: Option<String>,
        /// Archive across all bots
        #[arg(long)]
        all: bool,
        /// Archive entries before a UTC date (YYYY-MM-DD) or RFC 3339 timestamp
        #[arg(long)]
        before: Option<String>,
        /// Leave this many newest entries active
        #[arg(long)]
        keep: Option<usize>,
    },
    /// Save active posts and messages with attachments as JSONL
    Export {
        /// Export only this bot's history
        #[arg(long)]
        bot: Option<String>,
        /// Output file (defaults to a dated file under team/archive)
        #[arg(long)]
        out: Option<PathBuf>,
        /// Include archived entries as well
        #[arg(long)]
        include_archived: bool,
    },
    /// Return archived posts and messages to active history
    Restore {
        /// Restore only this bot's entries
        #[arg(long)]
        bot: Option<String>,
        /// Restore a post or message by ID
        #[arg(long)]
        id: Option<String>,
        /// Match an archive filename (ID.json) on the hub
        #[arg(long)]
        archive: Option<String>,
        /// Restore archived entries across all bots
        #[arg(long)]
        all: bool,
    },
    /// Permanently delete archived posts and messages
    Purge {
        /// Delete only this bot's archived entries
        #[arg(long)]
        bot: Option<String>,
        /// Delete archived entries for all bots
        #[arg(long)]
        all: bool,
        /// Confirm permanent deletion together with --yes
        #[arg(long)]
        confirm_permanent: bool,
    },
}
async fn manage(
    home: &Path,
    c: &Connection,
    action: InboxAction,
    yes: bool,
    machine: bool,
) -> Result<()> {
    use std::io::Write;
    let mut output = None;
    let (op, body) = match action {
        InboxAction::Clear {
            bot,
            all,
            before,
            keep,
        } => (
            "clear",
            json!({"bot":bot,"all":all,"before":before,"keep":keep,"copy":true}),
        ),
        InboxAction::Export {
            bot,
            out,
            include_archived,
        } => {
            output = out;
            (
                "export",
                json!({"bot":bot,"include_archived":include_archived}),
            )
        }
        InboxAction::Restore {
            bot,
            id,
            archive,
            all,
        } => (
            "restore",
            json!({"bot":bot,"all":all,"id":id,"archive":archive}),
        ),
        InboxAction::Purge {
            bot,
            all,
            confirm_permanent,
        } => {
            if !yes || !confirm_permanent {
                return Err(E::msg(
                    "Permanent deletion requires --confirm-permanent --yes",
                ));
            }
            (
                "purge",
                json!({"bot":bot,"all":all,"confirm_permanent":true}),
            )
        }
    };
    let destination = if matches!(op, "clear" | "export") {
        let path = output.unwrap_or_else(|| {
            let name = if op == "clear" {
                format!("clear-{}", super::id())
            } else {
                format!("export-{}", chrono::Utc::now().date_naive())
            };
            home.join("team/archive").join(format!("{name}.jsonl"))
        });
        let dir = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        fs::create_dir_all(dir)?;
        Some((tempfile::NamedTempFile::new_in(dir)?, path))
    } else {
        None
    };
    let bot = body["bot"]
        .as_str()
        .map(str::to_owned)
        .or_else(|| c.known_bot());
    let result = c
        .call(&format!("inbox/{op}"), Some(body), 60, budget())
        .await;
    let (mut response, sent) = c.connected(result, machine, bot.as_deref()).await?;
    if let Some((mut tmp, path)) = destination {
        let items = response["items"].take();
        let rows = items
            .as_array()
            .ok_or_else(|| E::msg("Invalid archive response"))?;
        for row in rows {
            writeln!(tmp, "{row}")?
        }
        tmp.persist(&path).map_err(|e| e.error)?;
        response["count"] = json!(rows.len());
        response["path"] = json!(path);
        response.as_object_mut().unwrap().remove("items");
    }
    let stuck = c.inspect(&mut response, machine, sent)?;
    println!("{response}");
    if stuck {
        std::process::exit(EXIT_STUCK)
    }
    Ok(())
}
fn host_connection(home: &Path) -> Connection {
    let read = |name: &str| -> Value {
        fs::read(home.join(name))
            .ok()
            .and_then(|v| serde_json::from_slice(&v).ok())
            .unwrap_or_default()
    };
    let prefs = read("companion.json");
    let desktop = desktop_record(home);
    let history = read("team/history.json");
    let dashboard = desktop["port"].is_u64()
        && desktop["url"].is_string()
        && (prefs["remote_enabled"] != true || !history["token"].is_string());
    let port = if dashboard {
        desktop["port"].as_u64()
    } else {
        prefs["remote_port"]
            .as_u64()
            .or_else(|| desktop["remote_port"].as_u64())
            .or_else(|| {
                history["address"]
                    .as_str()
                    .and_then(web)?
                    .port()
                    .map(u64::from)
            })
            .or_else(|| desktop["port"].as_u64())
    }
    .unwrap_or(7429);
    let token = history["token"]
        .as_str()
        .or_else(|| prefs["team_token"].as_str())
        .or_else(|| desktop["team_token"].as_str())
        .or_else(|| desktop["token"].as_str())
        .or_else(|| prefs["remote_token"].as_str())
        .unwrap_or_default();
    Connection {
        home: home.to_owned(),
        dashboard,
        host: true,
        url: format!("http://127.0.0.1:{port}"),
        token: token.into(),
        ..Default::default()
    }
}
fn connection(home: &Path, path: &Path) -> Connection {
    if !path.exists() && var("URL").is_none() && var("TOKEN").is_none() {
        return host_connection(home);
    }
    let saved: Connection = fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    Connection {
        home: home.to_owned(),
        dashboard: false,
        host: false,
        bot: saved.bot.filter(|b| !b.trim().is_empty()),
        url: var("URL").unwrap_or(saved.url),
        token: var("TOKEN").unwrap_or(saved.token),
        proxy: var("PROXY").or(saved.proxy),
    }
}
pub(crate) async fn bot_post(
    home: &Path,
    name: &str,
    message: &str,
    local_fallback: bool,
) -> Result<Option<Value>> {
    let c = connection(home, &credentials_dir(home).join("connection.json"));
    if !local_fallback && c.validate().is_err() {
        return Ok(None);
    }
    let bot = bot_name(Some(name.into()), c.bot.clone())?;
    let mut post = Post {
        usage: usage_log::today(home, &bot),
        bot,
        using_osminiai: Some(true),
        dedupe_key: Some(uuid::Uuid::new_v4().to_string()),
        ..prompt(Some(message.into()), false, None, vec![], false)?
    };
    redact(&mut post, &crate::secrets::Store::load(home)?)?;
    if local_fallback && (c.host || c.validate().is_err()) {
        // The dashboard also reads this locked history when no remote hub is paired.
        let home = home.to_owned();
        return tokio::task::spawn_blocking(move || super::Team::new(home).add(post))
            .await
            .map_err(|_| E::msg("Team writer stopped"))?
            .map(Some)
            .map_err(|_| E::msg("Could not save the Team summary"));
    }
    c.submit(post, false).await.map(Some)
}

pub(crate) async fn reachable(home: &Path) -> bool {
    connection(home, &credentials_dir(home).join("connection.json"))
        .check_posting(json!({}))
        .await
        .is_ok_and(|v| v["ok"] == true)
}
fn record(home: &Path, v: &Value) -> std::io::Result<()> {
    use std::io::Write;
    fs::create_dir_all(home)?;
    let mut f = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .read(true)
        .open(home.join("team-sent.jsonl"))?;
    f.lock()?;
    writeln!(
        f,
        "{}",
        json!({"host":v["host"],"time":v["time"],"message_id":v["message_id"],"state":"posted"})
    )
}
#[derive(Debug, Subcommand)]
pub enum OutboxAction {
    /// List queued posts and their last errors
    List,
    /// Retry queued posts for the current hub
    Flush {
        /// Retry every 15 seconds until empty or 15 minutes have passed
        #[arg(long)]
        watch: bool,
    },
}
#[derive(Serialize, Deserialize)]
struct OutboxEntry {
    id: uuid::Uuid,
    queued_at: chrono::DateTime<chrono::Utc>,
    attempts: u32,
    last_error: String,
    host: String,
    post: Post,
}
fn lockfile(home: &Path, name: &str) -> Result<fs::File> {
    fs::create_dir_all(home)?;
    Ok(fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(home.join(name))?)
}
fn read_queue(home: &Path) -> Result<Vec<OutboxEntry>> {
    match fs::read(home.join("team-outbox.json")) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(vec![]),
        Err(e) => Err(e.into()),
    }
}
fn edit_queue<T>(home: &Path, edit: impl FnOnce(&mut Vec<OutboxEntry>) -> T) -> Result<T> {
    let lock = lockfile(home, "team-outbox.data.lock")?;
    lock.lock()?;
    let mut items = read_queue(home)?;
    let result = edit(&mut items);
    let mut tmp = tempfile::NamedTempFile::new_in(home)?;
    serde_json::to_writer(&mut tmp, &items)?;
    tmp.as_file().sync_all()?;
    tmp.persist(home.join("team-outbox.json"))
        .map_err(|e| e.error)?;
    Ok(result)
}
fn spawn_watcher(home: &Path, explicit_home: bool) -> std::io::Result<()> {
    use std::process::{Command, Stdio};
    if var("NO_WATCHER").as_deref() == Some("1") {
        return Ok(());
    }
    let mut cmd = Command::new(env::current_exe()?);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    if explicit_home {
        cmd.arg("--home").arg(home);
    } else {
        cmd.env("OSMINIAI_HOME", home);
    }
    cmd.args(["team", "outbox", "flush", "--watch"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    Ok(())
}
impl Connection {
    async fn deliver(&self, post: &Post, limit: Duration) -> std::result::Result<Value, Failure> {
        // Downgrade only the wire copy for pre-1.9.2 and pre-1.9.0 hosts.
        let mut body = serde_json::to_value(post).map_err(|e| Failure::permanent(e.to_string()))?;
        let start = std::time::Instant::now();
        let mut v = loop {
            match self
                .call(
                    "post",
                    Some(body.clone()),
                    0,
                    limit.saturating_sub(start.elapsed()),
                )
                .await
            {
                Err(f) if f.status == 422 => {
                    let fields = body.as_object_mut().unwrap();
                    if fields.remove("needs_you").is_some() {
                        for key in ["question", "options", "needs_you_kind"] {
                            fields.remove(key);
                        }
                    } else if fields.remove("dedupe_key").is_none() {
                        return Err(f);
                    }
                }
                result => break result?,
            }
        };
        if v["ok"] == true && v.get("message_id").is_none() {
            v["legacy"] = json!(true);
            v["message_id"] = json!("unknown");
            v["time"] =
                json!(chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true));
        }
        if v["ok"] != true
            || v["message_id"].as_str().is_none_or(str::is_empty)
            || v["time"]
                .as_str()
                .is_none_or(|s| chrono::DateTime::parse_from_rfc3339(s).is_err())
        {
            let f = Failure::permanent("Team did not confirm the post");
            let _ = self.log("post", &f);
            return Err(f);
        }

        v["host"] = json!(self.origin());
        v["state"] = json!("posted");
        v["queued"] = json!(false);
        if let Err(e) = record(&self.home, &v) {
            eprintln!("Cannot save sent log: {e}")
        }
        Ok(v)
    }
    async fn submit(&self, post: Post, explicit_home: bool) -> Result<Value> {
        let failure = match self.deliver(&post, budget()).await {
            Ok(v) => return Ok(v),
            Err(f) => {
                self.note(Some(&f));
                if !f.transient {
                    return Err(f.into());
                }
                f
            }
        };
        let host = self.origin();
        let result = edit_queue(&self.home, |items| {
            let index = items
                .iter()
                .position(|item| item.host == host && item.post.dedupe_key == post.dedupe_key)
                .unwrap_or_else(|| {
                    items.push(OutboxEntry {
                        id: uuid::Uuid::new_v4(),
                        queued_at: chrono::Utc::now(),
                        attempts: 0,
                        last_error: String::new(),
                        host,
                        post,
                    });
                    items.len() - 1
                });
            let item = &mut items[index];
            item.attempts = item.attempts.saturating_add(failure.attempts);
            item.last_error = failure.message;
            json!({"ok":true,"state":"queued","queued":true,"outbox_id":item.id,"queued_at":item.queued_at,"host":item.host,"dedupe_key":item.post.dedupe_key,"error":item.last_error})
        })?;
        if let Err(e) = spawn_watcher(&self.home, explicit_home) {
            eprintln!("Cannot start outbox watcher: {e}")
        }
        Ok(result)
    }
    async fn flush(&self, quick: bool) -> Result<usize> {
        // Serialize deliveries, but allow enqueues while the network is slow.
        let lock = lockfile(&self.home, "team-outbox.flush.lock")?;
        match lock.try_lock() {
            Ok(()) => (),
            Err(fs::TryLockError::WouldBlock) => return Ok(0),
            Err(fs::TryLockError::Error(e)) => return Err(e.into()),
        }
        let mut sent = 0;
        let origin = self.origin();
        for entry in read_queue(&self.home)?
            .into_iter()
            .filter(|i| i.host == origin)
            .take(if quick { 20 } else { usize::MAX })
        {
            let result = self
                .deliver(&entry.post, if quick { Duration::ZERO } else { budget() })
                .await;
            self.note(result.as_ref().err());
            let failed = result.is_err();
            edit_queue(&self.home, |items| {
                if let Some(i) = items.iter().position(|item| item.id == entry.id) {
                    match result {
                        Ok(_) => {
                            items.remove(i);
                            sent += 1;
                        }
                        Err(f) => {
                            items[i].attempts = items[i].attempts.saturating_add(f.attempts);
                            items[i].last_error = f.message;
                        }
                    }
                }
            })?;
            if failed && quick {
                break;
            }
        }
        Ok(sent)
    }
    async fn watch(&self, sent: &mut usize) -> Result<()> {
        let lock = lockfile(&self.home, "team-outbox.lock")?;
        match lock.try_lock() {
            Ok(()) => (),
            Err(fs::TryLockError::WouldBlock) => return Ok(()),
            Err(fs::TryLockError::Error(e)) => return Err(e.into()),
        }
        loop {
            *sent += self.flush(true).await?;
            if let Some(bot) = self.known_bot() {
                let _ = health::maybe_send_heartbeat(&self.home, self, &bot).await;
            }
            if self.snapshot()?.queued_count == 0 {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_secs(15)).await;
        }
    }
}
fn read_wake_secret(path: &str) -> Result<String> {
    let mut value = String::new();
    if path == "-" {
        std::io::stdin().read_line(&mut value)?;
    } else {
        value = fs::read_to_string(path)?;
    }
    let cleaned = value
        .trim_start_matches('\u{feff}')
        .trim_end_matches(['\r', '\n']);
    if cleaned.is_empty() {
        return Err(E::msg("Wake secret cannot be empty"));
    }
    Ok(cleaned.to_owned())
}
fn save_private_secret(path: &Path, secret: &str) -> Result<()> {
    use std::io::Write;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent)?;
    #[cfg(unix)]
    if parent.file_name().is_some_and(|n| n == "team-client") {
        crate::adapters::login::private(parent)?;
    }
    let mut tmp = private_credential_tmp(parent)?;
    tmp.write_all(secret.as_bytes())?;
    tmp.as_file().sync_all()?;
    tmp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

#[cfg(all(test, windows))]
#[path = "client_windows_acl_tests.rs"]
mod windows_acl_tests;

fn wake_state_exit(state: &str) -> i32 {
    match state {
        "ready" => 0,
        "waiting_approval" => 2,
        "not_set_up" => 3,
        "test_failed" => 4,
        _ => 1,
    }
}
fn local_context(home: &Path, action: ContextAction) -> Result<Value> {
    require_owner()?;
    use context::Change;
    let change = match action {
        ContextAction::Show => return context::preview(home),
        ContextAction::Share { state } => Change::Share(state == "on"),
        ContextAction::Folder { operation, path } => {
            if operation == "add" {
                Change::AddFolder(path)
            } else {
                Change::RemoveFolder(path)
            }
        }
        ContextAction::Note { text, .. } => Change::Note(text.unwrap_or_default()),
    };
    Ok(json!({"settings":context::update(home, change)?}))
}

fn print_context(v: Value, machine: bool) {
    if machine {
        println!("{v}");
        return;
    }
    if let Some(settings) = v.get("settings") {
        println!("{settings:#}");
    }
    if let Some(text) = v["text"].as_str() {
        println!("{text}");
    } else if let Some(results) = v["results"].as_array() {
        println!(
            "{} results ({})",
            results.len(),
            v["hash"].as_str().unwrap_or_default()
        );
        if let Some(notice) = v["notice"].as_str() {
            println!("{notice}");
        }
        for hit in results {
            println!(
                "{}: {}",
                hit["path"].as_str().unwrap_or_default(),
                hit["snippet"].as_str().unwrap_or_default()
            );
        }
    } else if v["unchanged"] == true {
        println!("no change {}", v["hash"].as_str().unwrap_or_default());
    }
}

pub async fn run(
    home: PathBuf,
    explicit_home: bool,
    action: Action,
    machine: bool,
    yes: bool,
) -> Result<()> {
    let path = if explicit_home {
        home.join("team-client")
    } else {
        credentials_dir(&home)
    }
    .join("connection.json");
    match action {
        Action::Doctor { fix } => {
            return doctor::run(&connection(&home, &path), fix, machine).await
        }
        Action::Context {
            action: Some(action),
            ..
        } => {
            print_context(local_context(&home, action)?, machine);
        }
        Action::Context {
            since,
            search,
            action: None,
        } => {
            let c = connection(&home, &path);
            if c.dashboard {
                return Err(E::msg("Team context requires a bot connection"));
            }
            let query = [("since", since), ("q", search)];
            let v = c
                .call_with_query("context", None, 0, budget(), &query)
                .await;
            let v = c.complete(v, machine, c.known_bot().as_deref()).await?;
            if v.get("preview").is_some() {
                return Err(E::msg("Expected a Team bot connection"));
            }
            print_context(v, machine);
        }
        Action::Invite { bot } => {
            let v = local(home, json!({"op":"invite","bot":bot})).await?;
            if machine {
                println!("{v}")
            } else {
                println!(
                    "{}",
                    v["command"]
                        .as_str()
                        .ok_or_else(|| E::msg("Invite failed"))?
                )
            }
        }
        Action::Join {
            code,
            code_stdin,
            bot,
            proxy,
            replace,
        } => {
            let mut code = code.unwrap_or_default();
            if code_stdin {
                std::io::stdin().read_line(&mut code)?;
            }
            let parsed = parse_invite(clean(&code), bot, proxy)?;
            let preferred_existing = if replace {
                None
            } else {
                match inspect_saved_connection(&path) {
                    SavedConnection::Missing => None,
                    SavedConnection::Invalid => {
                        return Err(refuse_unreadable_connection(&path, &parsed.display_hub))
                    }
                    SavedConnection::Valid { hub, proxy } => {
                        if !parsed.hubs.iter().any(|h| h == &hub) {
                            return Err(refuse_hub_change(&hub, &parsed.display_hub));
                        }
                        Some((hub, proxy))
                    }
                }
            };
            let pref_ref = preferred_existing
                .as_ref()
                .map(|(h, p)| (h.as_str(), p.as_deref()));
            let (c, check_v, pref_auth_rejected) =
                join_connect(&home, &parsed, pref_ref).await?;
            let winning_hub =
                normalize_hub_url(&c.url).unwrap_or_else(|| parsed.display_hub.clone());
            let allowed_same_hubs = if pref_auth_rejected {
                vec![winning_hub.clone()]
            } else {
                parsed.hubs.clone()
            };
            let backup =
                commit_connection(&path, &c, &allowed_same_hubs, &winning_hub, replace)?;
            let mut wake_state = check_v
                .get("wake_state")
                .and_then(|s| s.as_str())
                .map(str::to_owned);
            let mut wake_setup = check_v
                .get("wake_setup")
                .and_then(|s| s.as_str())
                .map(str::to_owned);
            if wake_state.is_none() {
                if let Some(bot_s) = c.bot.as_deref() {
                    if let Ok(ws) = c
                        .call(
                            "wake-self",
                            Some(json!({"bot": bot_s, "op": "status"})),
                            0,
                            Duration::ZERO,
                        )
                        .await
                    {
                        wake_state = ws.get("state").and_then(|s| s.as_str()).map(str::to_owned);
                        wake_setup = ws.get("setup").and_then(|s| s.as_str()).map(str::to_owned);
                    }
                }
            }
            let setup_text = wake_state.as_deref().and_then(|ws| {
                wake_setup.clone().or_else(|| {
                    c.bot
                        .as_deref()
                        .and_then(|b| super::wake::status_setup_text(b, ws))
                })
            });
            if machine {
                let mut out = json!({"ok":true,"bot":c.bot});
                if let Some(bak) = &backup {
                    out["backup"] = json!(bak);
                }
                if let Some(ws) = &wake_state {
                    out["wake_state"] = json!(ws);
                    if ws != "ready" {
                        if let Some(setup) = &setup_text {
                            out["wake_setup"] = json!(setup);
                        }
                    }
                }
                println!("{out}");
                return Ok(());
            }
            if let Some(bak) = &backup {
                println!("Previous Team connection backed up to {}", bak.display());
            }
            println!("{}", super::INSTRUCTIONS);
            let name = serde_json::to_string(&c.bot)?;
            println!("osminiai team inbox --bot {name}\nosminiai team post --bot {name} --reply-to <id> --doing \"...\"");
            println!(
                "{}",
                super::route_rule(c.bot.as_deref().unwrap_or_default())
            );
            if let Some(ws) = &wake_state {
                match ws.as_str() {
                    "ready" => println!("Wake: ready"),
                    "waiting_approval" => {
                        println!("Wake: waiting for owner approval in OSminiAI.")
                    }
                    _ => println!(
                        "Wake: {ws}. {}",
                        setup_text.as_deref().unwrap_or_default()
                    ),
                }
            }
        }
        Action::Wake {
            action:
                Wake::Register {
                    bot,
                    url,
                    sign,
                    secret_file,
                    save_secret,
                    test,
                },
        } => {
            if url.is_none() && (secret_file.is_some() || save_secret.is_some()) {
                return Err(E::msg("--secret-file and --save-secret require --url"));
            }
            let c = connection(&home, &path);
            c.validate()?;
            let bot = bot_name(bot, c.bot.clone())?;
            if let Some(url) = url {
                let sign = sign.unwrap_or_else(|| "stripe".into());
                let mut body = json!({
                    "bot": bot,
                    "op": "register",
                    "url": url,
                    "sign": sign,
                });
                if let Some(sf) = &secret_file {
                    body["secret_value"] = json!(read_wake_secret(sf)?);
                }
                let mut v = c.request("wake-self", &body, 0).await?;
                if let Some(secret_val) = v
                    .as_object_mut()
                    .and_then(|m| m.remove("secret"))
                    .and_then(|s| s.as_str().map(str::to_owned))
                {
                    let dest = save_secret.unwrap_or_else(|| {
                        home.join("team-client")
                            .join(format!("wake-secret-{}.txt", &host::digest(bot.as_bytes())[..8]))
                    });
                    save_private_secret(&dest, &secret_val)?;
                    let dest_str = dest.display().to_string();
                    v["secret_file"] = json!(dest_str);
                    let sign_str = v["sign"].as_str().unwrap_or("stripe");
                    let header_str = v["header"].as_str().unwrap_or("OSminiAI-Wake-Signature");
                    v["verify"] = json!(super::wake::verify_instructions(
                        sign_str,
                        header_str,
                        Some(&dest_str),
                    ));
                }
                if test && v["state"] != "waiting_approval" {
                    let tv = c
                        .request("wake-self", &json!({"bot": bot, "op": "test"}), 0)
                        .await?;
                    v["state"] = tv["state"].clone();
                    v["tested"] = tv["tested"].clone();
                    if let Some(last) = tv.get("last") {
                        v["last"] = last.clone();
                    }
                    if let Some(setup) = tv.get("setup") {
                        v["setup"] = setup.clone();
                    }
                }
                if machine {
                    println!("{v}");
                } else {
                    let state = v["state"].as_str().unwrap_or("unknown");
                    println!(
                        "{}: {}",
                        state,
                        v["message"].as_str().unwrap_or_default()
                    );
                    if let Some(sf) = v["secret_file"].as_str() {
                        println!("Secret saved to: {sf}");
                    }
                    if let Some(verify) = v["verify"].as_str() {
                        println!("{verify}");
                    }
                    if let Some(last) = v["last"].as_str() {
                        println!("Test: {last}");
                    }
                    if let Some(setup) = v["setup"].as_str() {
                        println!("{setup}");
                    }
                }
                if test {
                    let code = wake_state_exit(v["state"].as_str().unwrap_or("unknown"));
                    if code != 0 {
                        std::process::exit(code);
                    }
                }
            } else {
                let op = if test { "test" } else { "status" };
                let mut v = c
                    .request("wake-self", &json!({"bot": bot, "op": op}), 0)
                    .await?;
                let state = v["state"].as_str().unwrap_or("unknown").to_owned();
                if state != "ready" && v.get("setup").is_none() {
                    if let Some(setup) = super::wake::status_setup_text(&bot, &state) {
                        v["setup"] = json!(setup);
                    }
                }
                if machine {
                    println!("{v}");
                } else {
                    println!("Wake: {state}");
                    if let Some(last) = v["last"].as_str() {
                        println!("Last: {last}");
                    }
                    if let Some(msg) = v["message"].as_str() {
                        println!("{msg}");
                    }
                    if let Some(setup) = v["setup"].as_str() {
                        println!("{setup}");
                    }
                }
                let code = wake_state_exit(&state);
                if code != 0 {
                    std::process::exit(code);
                }
            }
        }
        Action::Wake { action } => {
            let testing = matches!(action, Wake::Test { .. });
            let result = local(home, action.body()?).await?;

            if testing && result["last"] != "Test succeeded" {
                return Err(E::msg("Wake test failed"));
            }
            println!("{result}");
        }
        Action::Remove { bot } => {
            println!("{}", local(home, json!({"op":"remove","bot":bot})).await?)
        }
        Action::Connect {
            url,
            mut token,
            token_stdin,
            proxy,
            replace,
        } => {
            if token_stdin {
                let mut line = String::new();
                std::io::stdin().read_line(&mut line)?;
                token = Some(clean(&line).into());
            }
            let c = Connection {
                home: home.to_owned(),
                dashboard: false,
                host: false,
                bot: None,
                url: url.or_else(|| var("URL")).unwrap_or_default(),
                token: token.or_else(|| var("TOKEN")).unwrap_or_default(),
                proxy: proxy.or_else(|| var("PROXY")),
            };
            c.validate()?;
            client(&c.url, c.proxy.as_deref(), 10)?;
            let requested_hub =
                normalize_hub_url(&c.url).ok_or_else(|| E::msg("Invalid Team URL"))?;
            let allowed = vec![requested_hub.clone()];
            let backup = commit_connection(&path, &c, &allowed, &requested_hub, replace)?;
            if machine {
                let mut out = json!({"ok":true});
                if let Some(bak) = &backup {
                    out["backup"] = json!(bak);
                }
                println!("{out}");
            } else if let Some(bak) = &backup {
                println!("Previous Team connection backed up to {}", bak.display());
            }
        }
        action => {
            let c = connection(&home, &path);
            match action {
                Action::Outbox { action } => match action {
                    OutboxAction::List => {
                        let items = read_queue(&home)?;
                        let age = items.first().map_or(0, |i| {
                            (chrono::Utc::now() - i.queued_at).num_seconds().max(0)
                        });
                        let mut v = json!({"count":items.len(),"oldest_age_secs":age});
                        let stuck = c.inspect(&mut v, machine, 0)?;
                        if machine {
                            v["items"] = json!(items);
                            println!("{v}")
                        } else {
                            println!("{} queued", items.len());
                            for i in items {
                                println!("{} {} {} {}", i.id, i.queued_at, i.host, i.last_error)
                            }
                        }
                        if stuck {
                            std::process::exit(EXIT_STUCK)
                        }
                    }
                    OutboxAction::Flush { watch } => {
                        let sent = if watch {
                            let mut total = 0;
                            tokio::time::timeout(Duration::from_secs(900), c.watch(&mut total))
                                .await
                                .unwrap_or(Ok(()))?;
                            total
                        } else {
                            c.flush(false).await?
                        };
                        let remaining = read_queue(&home)?.len();
                        let mut v = json!({"sent":sent,"remaining":remaining});
                        let stuck = c.inspect(&mut v, machine, sent)?;
                        if machine {
                            println!("{v}")
                        } else if !watch {
                            println!("{sent} posted, {remaining} queued")
                        }
                        if stuck {
                            std::process::exit(EXIT_STUCK)
                        }
                    }
                },
                Action::Sent { limit } => {
                    let data = match fs::read_to_string(home.join("team-sent.jsonl")) {
                        Ok(s) => s,
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
                        Err(e) => return Err(e.into()),
                    };
                    let mut seen = std::collections::HashSet::new();
                    let mut rows: Vec<Value> = data
                        .lines()
                        .rev()
                        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
                        .filter(|v| seen.insert((v["host"].clone(), v["message_id"].clone())))
                        .take(limit)
                        .collect();
                    if c.host && rows.is_empty() && limit > 0 {
                        let v = c.request("check", &json!({"sent":limit}), 0).await?;
                        if let Some(sent) = v["sent"].as_array() {
                            rows=sent.iter().map(|r|json!({"host":c.url,"message_id":r["message_id"],"state":"posted","time":r["time"]})).collect();
                        }
                    }
                    if machine {
                        println!("{}", json!(rows))
                    } else {
                        for row in rows {
                            println!("{row}")
                        }
                    }
                }
                Action::Status { message_id } => {
                    let bot = c.known_bot();
                    let result = c
                        .call(
                            "check",
                            Some(json!({"message_id":message_id,"bot":bot})),
                            0,
                            budget(),
                        )
                        .await;
                    let v = c.complete(result, machine, bot.as_deref()).await?;
                    if message_id.is_some() && !v["exists"].is_boolean() {
                        return Err(E::msg("Team status unsupported"));
                    }
                    println!("{v}")
                }
                Action::Route {
                    bot: None,
                    set: None,
                    all: Some(mode),
                } if mode == "list" => {
                    let result = c.call("routes", None, 0, budget()).await;
                    let v = c
                        .complete(result, machine, c.known_bot().as_deref())
                        .await?;
                    let bots = v["bots"]
                        .as_array()
                        .ok_or_else(|| E::msg("Team route list unsupported"))?;
                    if machine {
                        println!("{v}")
                    } else {
                        let state = |on: &Value| if *on == true { "on" } else { "off" };
                        println!("all: {}", state(&v["route_all"]));
                        for b in bots {
                            println!(
                                "{}: {}",
                                b["bot"].as_str().unwrap_or_default(),
                                state(&b["route_outputs"])
                            );
                        }
                    }
                }
                Action::Route { bot, set, all } => {
                    if let Some(mode) = set.as_ref().or(all.as_ref()) {
                        let name = if all.is_some() {
                            None
                        } else {
                            Some(bot_name(bot, c.bot.clone())?)
                        };
                        let v = local(
                            home,
                            json!({"op":"route","on":mode=="on","all":all.is_some(),"bot":name}),
                        )
                        .await?;
                        if machine {
                            println!("{v}")
                        } else {
                            println!("{mode}")
                        }
                    } else {
                        let name = bot_name(bot, c.bot.clone())?;
                        let result = c.check_posting(json!({"bot":name})).await;
                        let r = c.complete(result, machine, Some(&name)).await;
                        let on = r.as_ref().is_ok_and(|v| v["route_outputs"] == true);
                        if machine {
                            let mut v =
                                json!({"bot":name,"reachable":r.is_ok(),"route_outputs":on});
                            if on {
                                v["route_rule"] = json!(super::route_rule(&name));
                            }
                            if let Ok(resp) = &r {
                                if let Some(n) = resp.get("outbox_flushed") {
                                    v["outbox_flushed"] = n.clone();
                                }
                                if let Some(ws) = resp.get("wake_state").and_then(|s| s.as_str()) {
                                    v["wake_state"] = json!(ws);
                                    if let Some(setup) =
                                        resp.get("wake_setup").and_then(|s| s.as_str())
                                    {
                                        v["wake_setup"] = json!(setup);
                                    } else if let Some(setup) = super::wake::setup_hint(&name, ws) {
                                        v["wake_setup"] = json!(setup);
                                    }
                                }
                            }
                            println!("{v}")
                        } else {
                            println!("{}", if on { "on" } else { "off" })
                        }
                        if let Err(e) = r {
                            eprintln!("{e}");
                            std::process::exit(1)
                        }
                        if !on {
                            std::process::exit(3)
                        }
                    }
                }
                Action::Inbox {
                    action: Some(action),
                    ..
                } => return manage(&home, &c, action, yes, machine).await,
                Action::Inbox { all: true, .. } => {
                    let result = c.call("inbox/active", Some(json!({})), 60, budget()).await;
                    let rows = c
                        .complete(result, machine, c.known_bot().as_deref())
                        .await?;
                    println!("{}", rows["items"]);
                }
                Action::Inbox { bot, wait, .. } => {
                    let bot = bot_name(bot, c.bot.clone())?;
                    let followup = if wait > 0 {
                        budget().min(Duration::from_secs(wait))
                    } else {
                        budget()
                    };
                    let result = c
                        .call(
                            "inbox",
                            Some(json!({"bot":bot,"wait":wait})),
                            wait,
                            followup,
                        )
                        .await;
                    let (mut rows, sent) = c.connected(result, machine, Some(&bot)).await?;
                    if let Ok(v) = c.call("check", Some(json!({"bot":bot})), 0, followup).await {
                        eprintln!("route_outputs={}", v["route_outputs"])
                    }
                    // Unacknowledged messages are offered again after a short lease.
                    let ack: Vec<_> = rows
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|r| r["id"].as_str())
                        .collect();
                    let ack_result = if ack.is_empty() {
                        Ok(Value::Null)
                    } else {
                        c.call("inbox", Some(json!({"bot":bot,"ack":ack})), 0, followup).await
                    };
                    if let Err(f) = &ack_result {
                        c.note(Some(f));
                    }
                    let stuck = c.inspect(&mut rows, machine, sent)?;
                    println!("{rows}");
                    if stuck {
                        std::process::exit(EXIT_STUCK)
                    }
                    ack_result?;
                }
                Action::Post {
                    bot,
                    doing,
                    needs_you,
                    question,
                    option,
                    approval,
                    using_osminiai,
                    link,
                    reply_to,
                    strict: _,
                    dedupe_key,
                } => {
                    c.validate()?;
                    let bot = bot_name(bot, c.bot.clone())?;
                    let mut p = Post {
                        usage: usage_log::today(&home, &bot),
                        bot,
                        using_osminiai: using_osminiai.map(|s| s == "yes"),
                        reply_to,
                        ..prompt(doing, needs_you, question, option, approval)?
                    };
                    use sha2::{Digest, Sha256};
                    p.dedupe_key = Some(match dedupe_key {
                        Some(k) if k.trim().is_empty() => return Err(E::msg("Empty dedupe key")),
                        Some(k) => format!("user:{:x}", Sha256::digest(k)),
                        None => format!(
                            "auto:{:x}",
                            Sha256::digest(if p.needs_you {
                                json!([
                                    p.bot,
                                    p.doing,
                                    p.reply_to,
                                    link,
                                    p.question,
                                    p.options,
                                    p.needs_you_kind
                                ])
                                .to_string()
                            } else {
                                json!([p.bot, p.doing, p.reply_to, link]).to_string()
                            })
                        ),
                    });
                    attach(&mut p, link)?;
                    redact(&mut p, &crate::secrets::Store::load(&home)?)?;
                    let mut v = match c.submit(p, explicit_home).await {
                        Ok(v) => v,
                        Err(e) => {
                            c.check_error(&e.to_string(), machine)?;
                            return Err(e);
                        }
                    };
                    let sent = if v["queued"] == true {
                        0
                    } else {
                        c.recover().await
                    };
                    let stuck = c.inspect(&mut v, machine, sent)?;
                    if machine {
                        println!("{v}")
                    } else if v["queued"] == true {
                        println!(
                            "queued {} for {} (will retry automatically): {}",
                            v["outbox_id"].as_str().unwrap(),
                            v["host"].as_str().unwrap(),
                            v["error"].as_str().unwrap()
                        )
                    } else {
                        println!(
                            "posted {} at {} to {}",
                            v["message_id"].as_str().unwrap(),
                            v["time"].as_str().unwrap(),
                            v["host"].as_str().unwrap()
                        );
                        eprintln!("route_outputs={}", v["route_outputs"])
                    }
                    if stuck {
                        std::process::exit(EXIT_STUCK)
                    }
                }
                _ => unreachable!(),
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn context_config_refuses_agent_commands() {
        use clap::Parser;
        #[derive(Parser)]
        struct Team {
            #[command(subcommand)]
            action: Action,
        }
        if !isolated() {
            return;
        }
        env::set_var(crate::native::AGENT_MARKER, "1");
        let dir = tempfile::tempdir().unwrap();
        for command in [
            "show",
            "share on",
            "share off",
            "folder add .",
            "folder remove .",
            "note hello",
            "note --clear",
        ] {
            let args = ["team", "context"]
                .into_iter()
                .chain(command.split_whitespace());
            let action = Team::try_parse_from(args).unwrap().action;
            assert!(run(dir.path().into(), true, action, false, false)
                .await
                .unwrap_err()
                .to_string()
                .contains("Local dashboard access required"));
        }
        assert!(!dir.path().join("team/context.json").exists());
    }

    // Run each case in its own process so proxy variables never race other tests.
    fn isolated() -> bool {
        if env::var_os("TEAM_TEST_CHILD").is_some() {
            return true;
        }
        let status = std::process::Command::new(env::current_exe().unwrap())
            .arg("--exact")
            .arg(std::thread::current().name().unwrap())
            .env("TEAM_TEST_CHILD", "1")
            .env("OSMINIAI_TEAM_RETRY_MS", "300")
            .env("OSMINIAI_TEAM_NO_WATCHER", "1")
            .env_remove("NO_PROXY")
            .env_remove("no_proxy")
            .env("HTTP_PROXY", "http://127.0.0.1:1")
            .status()
            .unwrap();
        assert!(status.success());
        false
    }
    async fn fixture() -> (tempfile::TempDir, Connection, TcpListener) {
        let home = tempfile::tempdir().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let c = Connection {
            home: home.path().into(),
            url: format!("http://{}", listener.local_addr().unwrap()),
            token: "private-test-token".into(),
            ..Default::default()
        };
        (home, c, listener)
    }
    async fn reply(listener: &TcpListener, status: u16, body: &str) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut data = vec![];
        loop {
            assert!(socket.read_buf(&mut data).await.unwrap() > 0);
            let text = String::from_utf8_lossy(&data);
            if let Some((head, payload)) = text.split_once("\r\n\r\n") {
                let len = head
                    .to_ascii_lowercase()
                    .lines()
                    .find_map(|line| line.strip_prefix("content-length: ")?.parse::<usize>().ok())
                    .unwrap_or(0);
                if payload.len() >= len {
                    break;
                }
            }
        }
        socket.write_all(format!("HTTP/1.1 {status} Mock\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).as_bytes()).await.unwrap();
        String::from_utf8(data).unwrap()
    }
    #[tokio::test]
    async fn http_error_reasons() {
        for (status, body, reason) in [
            (400, r#"{"error":"invalid bot"}"#, "invalid bot"),
            (403, " denied ", "denied"),
            (503, "server busy", "server busy"),
        ] {
            let response = axum::http::Response::builder()
                .status(status)
                .body(body)
                .unwrap();
            let err = decode_response(response.into()).await.unwrap_err();
            assert_eq!(err.status, status);
            assert!(err.message.ends_with(reason), "{}", err.message);
            assert_eq!(err.transient, status == 503);
        }
    }

    #[test]
    fn wake_command_sources() {
        use clap::Parser;
        #[derive(Parser)]
        struct Args {
            #[command(subcommand)]
            wake: Wake,
        }
        let parse = |args: &[&str]| {
            Args::try_parse_from(
                ["wake", "set", "--bot", "test"]
                    .into_iter()
                    .chain(args.iter().copied()),
            )
            .map_err(|e| E::msg(e.to_string()))?
            .wake
            .body()
        };
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("command.txt");
        let path = file.to_str().unwrap();
        let array = r#"["run","--flag","a b"]"#;
        let object = r#"{"command":"run","args":["--flag","a b"]}"#;
        for raw in [array, object] {
            assert_eq!(
                parse(&["--command-json", raw]).unwrap()["action"]["argv"],
                json!(["run", "--flag", "a b"])
            );
        }
        for raw in [array, object, "\u{feff}run\r\n\r\n--flag\na b"] {
            fs::write(&file, raw).unwrap();
            for flag in ["--args-file", "--command-file"] {
                assert_eq!(
                    parse(&[flag, path]).unwrap()["action"]["argv"],
                    json!(["run", "--flag", "a b"])
                );
            }
        }
        for raw in ["", "[]", "[1]", "{", r#"{"command":"run","args":false}"#] {
            fs::write(&file, raw).unwrap();
            assert!(parse(&["--args-file", path]).is_err());
            assert!(parse(&["--command-json", raw]).is_err());
        }
        assert!(parse(&["--command-json", array, "--url", "https://example.invalid"]).is_err());
        assert!(parse(&["--command", "run", "--command-json", array]).is_err());
    }
    fn post() -> Post {
        Post {
            bot: "Bee".into(),
            doing: "hello".into(),
            dedupe_key: Some("stable".into()),
            ..Default::default()
        }
    }
    #[tokio::test]
    async fn retries_service_unavailable() {
        if !isolated() {
            return;
        }
        let (_home, c, listener) = fixture().await;
        let (result, ()) = tokio::join!(c.submit(post(), false), async {
            reply(&listener, 503, "busy").await;
            reply(&listener, 200, r#"{"ok":true}"#).await;
        });
        let v = result.unwrap();
        assert_eq!(v["state"], "posted");
        assert_eq!(v["queued"], false);
        let log = fs::read_to_string(c.home.join("team-client.log")).unwrap();
        assert!(log.contains("503") && log.contains("busy"));
    }
    #[tokio::test]
    async fn offline_posts_queue_once() {
        if !isolated() {
            return;
        }
        let (_home, c, listener) = fixture().await;
        drop(listener);
        let v = c.submit(post(), false).await.unwrap();
        assert_eq!(v["state"], "queued");
        assert_eq!(
            v["outbox_id"],
            c.submit(post(), false).await.unwrap()["outbox_id"]
        );
        let items = read_queue(&c.home).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].post.dedupe_key.as_deref(), Some("stable"));
        assert!(items[0].last_error.to_lowercase().contains("connect"));
    }
    #[tokio::test]
    async fn flush_preserves_key_and_records_delivery() {
        if !isolated() {
            return;
        }
        let (_home, c, listener) = fixture().await;
        let (queued, ()) = tokio::join!(c.submit(post(), false), async {
            for _ in 0..2 {
                reply(&listener, 503, "busy").await;
            }
        });
        assert_eq!(queued.unwrap()["queued"], true);
        let (sent, request) = tokio::join!(
            c.flush(false),
            reply(
                &listener,
                200,
                r#"{"ok":true,"message_id":"confirmed","time":"2026-01-01T00:00:00Z"}"#
            )
        );
        assert_eq!(sent.unwrap(), 1);
        assert!(request.contains(r#""dedupe_key":"stable""#));
        assert!(read_queue(&c.home).unwrap().is_empty());
        let row: Value =
            serde_json::from_slice(&fs::read(c.home.join("team-sent.jsonl")).unwrap()).unwrap();
        assert_eq!(row["state"], "posted");
        assert_eq!(row["message_id"], "confirmed");
    }
    #[tokio::test]
    async fn proxy_selection() {
        if !isolated() {
            return;
        }
        let (_home, mut c, listener) = fixture().await;
        let (direct, _) = tokio::join!(
            c.call("routes", None, 0, Duration::ZERO),
            reply(&listener, 200, "{}")
        );
        direct.unwrap();
        env::set_var("HTTP_PROXY", &c.url);
        c.url = "http://remote.invalid".into();
        for explicit in [false, true] {
            if explicit {
                c.proxy = env::var("HTTP_PROXY").ok();
                env::set_var("HTTP_PROXY", "http://127.0.0.1:1");
            }
            let (result, request) = tokio::join!(
                c.call("routes", None, 0, Duration::ZERO),
                reply(&listener, 200, "{}")
            );
            result.unwrap();
            assert!(request.starts_with("GET http://remote.invalid/"));
        }
    }
    #[tokio::test]
    async fn logs_cause_without_credentials() {
        if !isolated() {
            return;
        }
        let (_home, c, listener) = fixture().await;
        let (result, _) = tokio::join!(
            c.submit(post(), false),
            reply(
                &listener,
                401,
                "denied private-test-token Authorization: Bearer private-test-token"
            )
        );
        assert!(result.is_err());
        let log = fs::read_to_string(c.home.join("team-client.log")).unwrap();
        assert!(log.contains("401") && log.contains("denied"));
        assert!(!log.contains(&c.token) && !log.contains("Authorization"));
        assert!(read_queue(&c.home).unwrap().is_empty());
    }
    #[test]
    fn piped_text_drops_byte_order_mark() {
        assert_eq!(clean("\u{feff}osm1.abc\r\n"), "osm1.abc");
    }
    #[test]
    fn posts_never_carry_sender_secrets() {
        let dir = tempfile::tempdir().unwrap();
        let value = uuid::Uuid::new_v4().to_string();
        let setting = ("env".into(), "fake".into(), "KEY".into(), value.clone());
        crate::secrets::update(dir.path(), "sample".into(), Some(setting)).unwrap();
        let store = crate::secrets::Store::load(dir.path()).unwrap();
        let post = || Post {
            dedupe_key: None,
            bot: "bot".into(),
            doing: format!("token is {value}"),
            using_osminiai: None,
            usage: None,
            links: vec![],
            files: vec![],
            reply_to: None,
            ..Default::default()
        };
        let mut p = post();
        redact(&mut p, &store).unwrap();
        assert_eq!(p.doing, "token is [REDACTED]");
        let mut p = post();
        p.links.push(format!("https://example.invalid/?k={value}"));
        assert!(redact(&mut p, &store).is_err());
        let mut p = post();
        p.files.push(Upload {
            name: format!("{value}.txt"),
            data: String::new(),
        });
        assert!(redact(&mut p, &store).is_err());
        let mut p = post();
        p.bot = value;
        assert!(redact(&mut p, &store).is_err());
    }

    #[test]
    fn wake_secret_private_save_regression() {
        let root = tempfile::tempdir().unwrap();
        for parent in [root.path().join("team-client"), root.path().join("custom")] {
            fs::create_dir(&parent).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&parent, fs::Permissions::from_mode(0o755)).unwrap();
            }
            let path = parent.join("wake-secret-test.txt");
            save_private_secret(&path, "test-only-placeholder").unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                assert_eq!(
                    fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                    0o600
                );
                let expected = if parent.ends_with("team-client") {
                    0o700
                } else {
                    0o755
                };
                assert_eq!(
                    fs::metadata(&parent).unwrap().permissions().mode() & 0o777,
                    expected
                );
            }
            assert_eq!(fs::read_dir(&parent).unwrap().count(), 1);
        }
        // Keep the Windows before-write guard covered by the default Linux run.
        let source = include_str!("client.rs");
        for (start, end) in [
            ("fn save_private_secret(", "fn wake_state_exit("),
            (
                "fn prepare_private_connection_tmp(",
                "fn save_private_connection(",
            ),
            ("fn replace_with_backup(", "fn commit_connection("),
        ] {
            let body = source
                .split_once(start)
                .unwrap()
                .1
                .split_once(end)
                .unwrap()
                .0;
            let secure = body.find("private_credential_tmp(").unwrap();
            assert!(
                secure < body.find("tmp.write_all(").unwrap(),
                "ACL must precede secret writes"
            );
        }
        let helper = source
            .split_once("fn private_credential_tmp(")
            .unwrap()
            .1
            .split_once("fn prepare_private_connection_tmp(")
            .unwrap()
            .0;
        assert!(helper.contains("D:P(A;;FA;;;OW)(A;;FA;;;SY)"));
        assert!(helper.contains("ConvertStringSecurityDescriptorToSecurityDescriptorW("));
        assert!(helper.contains("CreateFileW("));
        assert!(helper.contains("CREATE_NEW,"));
        assert!(helper.contains("&sa,"));
        assert!(!helper.contains("private_windows_handle("));
    }

    #[test]
    fn hub_url_normalization_and_backup_guard() {
        // Case-insensitive scheme/host, default ports, and trailing slashes normalize identically.
        for (a, b) in [
            ("http://Example.COM:80/", "HTTP://example.com"),
            ("https://TEAM.Example.Org:443/", "HTTPS://team.example.org"),
            ("http://127.0.0.1:7429/", "HTTP://127.0.0.1:7429"),
            ("http://[2001:DB8::0:1]:7429/", "http://[2001:db8::1]:7429"),
            ("http://[::1]:80/", "http://[::1]"),
        ] {
            assert_eq!(
                normalize_hub_url(a),
                normalize_hub_url(b),
                "{a} vs {b}"
            );
            assert!(normalize_hub_url(a).is_some());
        }
        // Non-default ports and different schemes remain distinct.
        assert_ne!(
            normalize_hub_url("http://example.com:7429"),
            normalize_hub_url("http://example.com:7430")
        );
        assert_ne!(
            normalize_hub_url("http://example.com"),
            normalize_hub_url("https://example.com")
        );
        // URLs with paths, queries, fragments, or userinfo are rejected.
        for bad in [
            "http://user:secret@example.com/",
            "http://example.com/secret",
            "http://example.com/?token=123",
            "http://example.com/#frag",
        ] {
            assert!(normalize_hub_url(bad).is_none(), "{bad}");
        }

        // Direct check-and-save unit checks: exact byte preservation on refusal, unique 0600 backups on --replace,
        // corrupt file refusal, and backup failure preventing replacement.
        let dir = tempfile::tempdir().unwrap();
        let client_dir = dir.path().join("team-client");
        let path = client_dir.join("connection.json");
        let c1 = Connection {
            url: "http://hub-one.example:7429".into(),
            token: "tok-secret-1".into(),
            bot: Some("BotA".into()),
            ..Default::default()
        };
        let hub1 = normalize_hub_url(&c1.url).unwrap();
        assert!(commit_connection(&path, &c1, std::slice::from_ref(&hub1), &hub1, false)
            .unwrap()
            .is_none());

        // Write custom-formatted bytes for hub-one to verify byte-for-byte preservation.
        let exact_bytes = b"{\n  \"bot\": \"BotA\",\n  \"url\": \"http://hub-one.example:7429/\",\n  \"token\": \"tok-secret-1\",\n  \"proxy\": null\n}\n";
        fs::write(&path, exact_bytes).unwrap();

        let c2 = Connection {
            url: "http://hub-two.example:7429".into(),
            token: "tok-secret-1".into(), // Same token string must NOT make an unrelated hub count as same!
            bot: Some("BotB".into()),
            ..Default::default()
        };
        let hub2 = normalize_hub_url(&c2.url).unwrap();
        let err = commit_connection(&path, &c2, std::slice::from_ref(&hub2), &hub2, false)
            .unwrap_err()
            .to_string();
        assert!(err.contains("http://hub-one.example:7429"));
        assert!(err.contains("http://hub-two.example:7429"));
        assert!(err.contains("--replace"));
        assert!(!err.contains("tok-secret-1"));
        assert_eq!(fs::read(&path).unwrap(), exact_bytes);

        // Replacing twice creates two distinct 0600 backups without overwriting the first.
        let bak1 = commit_connection(&path, &c2, std::slice::from_ref(&hub2), &hub2, true)
            .unwrap()
            .unwrap();
        assert_eq!(fs::read(&bak1).unwrap(), exact_bytes);
        let after_first_replace = fs::read(&path).unwrap();
        let bak2 = commit_connection(&path, &c1, std::slice::from_ref(&hub1), &hub1, true)
            .unwrap()
            .unwrap();
        assert_ne!(bak1, bak2);
        assert_eq!(fs::read(&bak1).unwrap(), exact_bytes, "earlier backup preserved");
        assert_eq!(fs::read(&bak2).unwrap(), after_first_replace);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for f in [&path, &bak1, &bak2] {
                assert_eq!(fs::metadata(f).unwrap().permissions().mode() & 0o077, 0);
            }
        }

        // Corrupt file is refused without --replace and preserved byte-for-byte; --replace backs it up.
        let corrupt_bytes = b"{not-valid-json secret-inside";
        fs::write(&path, corrupt_bytes).unwrap();
        let err = commit_connection(&path, &c2, std::slice::from_ref(&hub2), &hub2, false)
            .unwrap_err()
            .to_string();
        assert!(err.contains("--replace") && !err.contains("secret-inside"));
        assert_eq!(fs::read(&path).unwrap(), corrupt_bytes);
        let bak_corrupt = commit_connection(&path, &c2, std::slice::from_ref(&hub2), &hub2, true)
            .unwrap()
            .unwrap();
        assert_eq!(fs::read(&bak_corrupt).unwrap(), corrupt_bytes);

        // If backup fails (e.g. read-only directory on Unix), replacement fails without modifying connection.json.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let current_bytes = fs::read(&path).unwrap();
            fs::set_permissions(&client_dir, fs::Permissions::from_mode(0o500)).unwrap();
            let res = commit_connection(&path, &c1, std::slice::from_ref(&hub1), &hub1, true);
            fs::set_permissions(&client_dir, fs::Permissions::from_mode(0o700)).unwrap();
            assert!(res.is_err(), "expected failure when backup cannot be created");
            assert_eq!(fs::read(&path).unwrap(), current_bytes, "connection.json untouched");
        }
    }
}
