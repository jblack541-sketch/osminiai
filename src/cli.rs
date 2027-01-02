mod announce;
mod setup;
mod watch;

use clap::{CommandFactory, FromArgMatches, Parser, Subcommand};
use osminiai::bench::{run_bench, BenchConfig};
use osminiai::config::{default_home, Capabilities, KernelConfig};
use osminiai::demo::{demo_config, run_demo};
use osminiai::kernel::Kernel;
use osminiai::mcp::McpServer;
use osminiai::server::{serve_with, ui_bind, ServeOptions};
use osminiai::usage_log;
use std::path::PathBuf;

#[derive(Parser, Debug)]
#[command(
    name = "osminiai",
    version,
    about = "Lightweight headless OS for AI agents",
    after_help = "Run osminiai with no command to open the local visual dashboard (same as `osminiai ui`)."
)]
pub(crate) struct Cli {
    /// Print agent results as JSON (also accepted after agent).
    #[arg(long = "json")]
    agent_json: bool,
    /// Data directory (defaults to $OSMINIAI_HOME or ./.osminiai). Host prefers the running
    /// app. Team prefers a local Team history, then the app. --home isolates Team credentials.
    #[arg(long, global = true)]
    home: Option<PathBuf>,

    /// Keep state in memory only
    #[arg(long, global = true)]
    memory_only: bool,

    /// Default session id
    #[arg(long, global = true, default_value = "default")]
    session: String,

    /// Register a read-only host folder as <host_path>:<alias>
    #[arg(long = "mount-ro", global = true)]
    mount_ro: Vec<String>,

    /// Do not show the Windows desktop Mini companion or tray icon
    #[arg(long = "no-mini", global = true, alias = "no-companion")]
    no_mini: bool,

    /// Do not check for a newer OSminiAI version when the dashboard starts
    #[arg(long = "no-update-check", global = true)]
    no_update_check: bool,

    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand, Debug)]
enum Commands {
    Agent {
        #[command(subcommand)]
        action: crate::agent::cli::AgentCmd,
        #[arg(long, global = true)]
        json: bool,
    },
    /// Prepare the home and requested desktop integrations
    Setup {
        #[arg(long,requires="yes",conflicts_with_all=["voice","autostart","shortcut"])]
        uninstall: bool,
        #[arg(long)]
        yes: bool,
        #[arg(long)]
        json: bool,
        #[arg(long)]
        shortcut: bool,
        #[arg(long)]
        autostart: bool,
        #[arg(long)]
        voice: bool,
    },
    /// Monitor bots bypassing OSminiAI
    Watchdog {
        #[arg(long, global = true)]
        json: bool,
        #[command(subcommand)]
        action: osminiai::watchdog::Action,
    },
    /// Pair, post updates, read an inbox or configure local wake actions
    Team {
        /// Use JSON output where supported
        #[arg(long, global = true)]
        json: bool,
        /// Confirm inbox purge together with --confirm-permanent
        #[arg(long, global = true)]
        yes: bool,
        #[command(subcommand)]
        action: osminiai::companion::team::Action,
    },
    /// Set up this computer as a server, and connect servers and PCs to move files
    Servers {
        #[arg(long, global = true)]
        json: bool,
        #[command(subcommand)]
        action: osminiai::servers::Action,
    },
    /// Register OSminiAI as an MCP server for an agent
    Connect(crate::connect::Options),
    /// Remove OSminiAI from an agent
    Disconnect(crate::connect::Options),
    /// Show the command, tool and adapter reference
    Guide {
        #[arg(long, default_value = "md", value_parser=["md","json"])]
        format: String,
    },
    /// Manage the opt-in local usage log
    Usage {
        #[arg(long, global = true)]
        yes: bool,
        #[command(subcommand)]
        action: usage_log::Action,
    },
    /// Configure host access. Shells grant arbitrary execution as your user.
    Host {
        #[command(subcommand)]
        action: osminiai::host::Action,
    },
    /// Report progress to a running Desktop Mini
    Companion {
        #[command(subcommand)]
        action: CompanionAction,
        #[arg(long, global = true)]
        url: Option<String>,
        #[arg(long, global = true)]
        token: Option<String>,
        #[arg(long, global = true)]
        json: bool,
    },
    /// Run as a stdio MCP server
    Mcp,
    /// Run the headless daemon with REST/JSON-RPC + MCP HTTP
    Serve {
        #[arg(long, default_value = "127.0.0.1:7420")]
        bind: String,
        /// Open the local dashboard in the default browser
        #[arg(long)]
        open: bool,
        /// Exit after this many seconds with no browser or adapter work
        #[arg(long = "idle-timeout-secs")]
        idle_timeout_secs: Option<u64>,
    },
    /// Open the local visual dashboard in a browser
    Ui {
        /// Port for the dashboard server (falls back if busy)
        #[arg(long, default_value_t = 7777)]
        port: u16,
        /// Address to bind (default: 127.0.0.1). Use a non-loopback address only if you intend to.
        #[arg(long, default_value = "127.0.0.1")]
        bind: String,
        /// Do not open a browser window automatically
        #[arg(long)]
        no_open: bool,
        /// Open the dashboard in the default web browser
        #[arg(long)]
        browser: bool,
        /// Do not show the Windows desktop Mini companion or tray icon
        #[arg(long = "no-mini", alias = "no-companion")]
        no_mini: bool,
        /// Do not check for a newer OSminiAI version after the dashboard starts
        #[arg(long = "no-update-check")]
        no_update_check: bool,
    },
    /// Inspect or mutate a session workspace
    Vfs {
        #[command(subcommand)]
        action: VfsCmd,
    },
    /// Manage snapshots
    Snapshot {
        #[command(subcommand)]
        action: SnapCmd,
    },
    /// Run an AI task, Wasm module or policy-gated native command
    Run {
        #[arg(long)]
        task: Option<String>,
        #[arg(long)]
        bot: Option<String>,
        #[arg(long)]
        job_type: Option<String>,
        #[arg(long)]
        model: Option<String>,
        #[arg(long)]
        post_to_team: bool,
        #[arg(long)]
        json: bool,
        #[arg(long)]
        wasm: Option<PathBuf>,
        #[arg(long)]
        wat: Option<PathBuf>,
        #[arg(long)]
        func: Option<String>,
        #[arg(long)]
        fuel: Option<u64>,
        #[arg(long)]
        timeout_ms: Option<u64>,
        #[arg(last = true)]
        cmd: Vec<String>,
    },
    /// Self-contained demo and micro-benchmark
    Demo {
        #[arg(long)]
        interactive: bool,
    },
    /// Discover or run headless host adapters
    Adapters {
        #[command(subcommand)]
        action: Box<AdapterCmd>,
    },
    /// List or register read-only host folders
    Mounts {
        #[command(subcommand)]
        action: MountCmd,
    },
    /// Run the reproducible head-to-head benchmark suite
    Bench {
        /// Emit machine-readable JSON instead of Markdown
        #[arg(long)]
        json: bool,
        /// Shorter sample counts for smoke tests
        #[arg(long)]
        quick: bool,
    },
    /// Save, inspect, and run reusable multi-step skills
    Skills {
        #[command(subcommand)]
        action: SkillCmd,
    },
    /// Install or list portable tools
    Tools {
        #[command(subcommand)]
        action: ToolCmd,
    },
    /// Check for a newer OSminiAI release and install it
    Update {
        #[arg(long)]
        yes: bool,
        #[arg(long)]
        json: bool,
        /// Control background updates
        #[arg(long,value_parser=["on","off","status"],conflicts_with_all=["check","rollback","force"])]
        auto: Option<String>,
        /// Restore the previous installation
        #[arg(long, conflicts_with_all = ["check", "force"])]
        rollback: bool,
        /// Only check whether a newer version is available
        #[arg(long, conflicts_with = "force")]
        check: bool,
        /// Reinstall the latest release even if already on the latest version (repairs missing desktop/bundle files)
        #[arg(long)]
        force: bool,
    },
    /// Show environment diagnostics (graphics/CPU renderer readiness)
    Doctor {
        /// Emit machine-readable JSON instead of human text
        #[arg(long)]
        json: bool,
    },
    /// List buttons, links, and fields on a page as a compact numbered map
    Browser {
        #[command(subcommand)]
        action: BrowserCmd,
    },
    /// Compare pictures or check whether a picture looks blank
    Visual {
        #[command(subcommand)]
        action: VisualCmd,
    },
    /// Record actions and save them as a reusable skill
    Record {
        #[command(subcommand)]
        action: RecordCmd,
    },
    /// Optional local AI helpers (Ollama). Off unless you turn them on.
    Ai {
        #[command(subcommand)]
        action: AiCmd,
    },
}

#[derive(Subcommand, Debug)]
enum BrowserCmd {
    /// Print a compact numbered list of visible page controls
    PageMap {
        /// Page URL, or a workspace HTML file path
        target: String,
        #[arg(long)]
        html_path: bool,
        #[arg(long)]
        timeout_ms: Option<u64>,
        /// Keep a named live tab open between calls
        #[arg(long)]
        tab: Option<String>,
        /// Reuse a live tab that is already on this URL
        #[arg(long = "reuse-tab")]
        reuse_tab: bool,
        /// Reload even when the live tab is already on this URL
        #[arg(long = "force-reload")]
        force_reload: bool,
        /// Use learned per-site speed settings (default on)
        #[arg(long)]
        auto: bool,
        /// Ignore learned per-site speed settings
        #[arg(long = "no-auto")]
        no_auto: bool,
        /// Forward this call to the warm background browser daemon
        #[arg(long)]
        daemon: bool,
    },
    /// Show or clear learned per-site browser speed profiles
    Profiles {
        /// Remove every learned site profile
        #[arg(long)]
        clear: bool,
        /// Remove one origin, e.g. https://example.com
        #[arg(long)]
        origin: Option<String>,
    },
    /// List or close named live browser tabs
    Tabs {
        /// Close this named live tab
        #[arg(long)]
        close: Option<String>,
    },
    /// Start, stop, or inspect the auto-idle background browser daemon
    Daemon {
        #[command(subcommand)]
        action: DaemonCmd,
    },
}

#[derive(Subcommand, Debug)]
enum DaemonCmd {
    /// Start the background browser daemon if it is not already running
    Start,
    /// Stop the background browser daemon
    Stop,
    /// Show whether the background browser daemon is running
    Status,
    /// Turn automatic daemon use on or off for later CLI calls
    Auto {
        #[arg(long)]
        enable: bool,
        #[arg(long)]
        disable: bool,
    },
}

#[derive(Subcommand, Debug)]
enum VisualCmd {
    /// Compare two PNG files
    Diff {
        before: PathBuf,
        after: PathBuf,
        /// Also write a highlight picture of changed pixels
        #[arg(long)]
        overlay: Option<PathBuf>,
    },
    /// Check whether a PNG looks blank
    Check { image: PathBuf },
}

#[derive(Subcommand, Debug)]
enum RecordCmd {
    /// Start recording workspace and browser actions
    Start,
    /// Stop recording
    Stop,
    /// Show whether recording is on
    Status,
    /// Save the recorded actions as a skill
    Save {
        /// Skill name, e.g. save-notes
        name: String,
        /// Optional output path (default: <home>/skills/<name>.json)
        #[arg(long)]
        path: Option<PathBuf>,
    },
}

#[derive(Subcommand, Debug)]
enum AiCmd {
    /// Show whether local AI is on and reachable
    Status,
    /// Summarize recent activity in one plain-English line
    Summarize {
        /// Optional text to summarize
        text: Option<String>,
    },
    /// Turn local AI on or off
    Config {
        #[arg(long)]
        enable: bool,
        #[arg(long)]
        disable: bool,
        #[arg(long)]
        model: Option<String>,
        #[arg(long)]
        endpoint: Option<String>,
    },
}

#[derive(Subcommand, Debug)]
enum ToolCmd {
    /// List the curated tool catalog for this computer
    Catalog,
    /// List portable tools installed under <home>/tools
    List,
    /// Install one or more catalog or custom portable tools
    Install {
        /// Tool names, e.g. ffmpeg or ffmpeg jq node yt-dlp
        #[arg(required = true, num_args = 1.., value_name = "NAME")]
        names: Vec<String>,
        /// Custom portable download URL
        #[arg(long)]
        url: Option<String>,
        /// Expected SHA-256 hex digest
        #[arg(long)]
        sha256: Option<String>,
        /// Relative path to the binary inside the archive
        #[arg(long)]
        bin: Option<String>,
        /// Use a system package manager if policy allows
        #[arg(long)]
        system: bool,
        /// Preview the download URL or package-manager command
        #[arg(long)]
        dry_run: bool,
        /// Allow HTTP downloads for local test servers
        #[arg(long)]
        allow_http: bool,
    },
    /// Remove a portable tool and its adapter registration
    Remove {
        /// Tool name
        name: String,
    },
}

#[derive(Subcommand, Debug)]
enum SkillCmd {
    /// List available skills
    List,
    /// Show a skill's inputs and steps
    Show {
        /// Skill name
        name: String,
    },
    /// Install a skill JSON file into <home>/skills
    Add {
        /// Path to a skill JSON file
        path: Option<PathBuf>,
        /// Read the skill JSON from a host path
        #[arg(long = "from-file")]
        from_file: Option<PathBuf>,
        /// Read the skill JSON from standard input
        #[arg(long)]
        stdin: bool,
    },
    /// Remove a skill installed in <home>/skills
    Remove {
        /// Skill name
        name: String,
    },
    /// Run a skill in the current session
    Run {
        /// Skill name
        name: String,
        /// Input value as key=value (repeatable)
        #[arg(long = "var")]
        vars: Vec<String>,
        /// Show resolved steps without running them
        #[arg(long)]
        dry_run: bool,
    },
    /// Import a skill, bundle, or folder of skills
    Import {
        /// Skill JSON file, bundle JSON file, or directory
        path: Option<PathBuf>,
        /// Read skill or bundle JSON from standard input
        #[arg(long)]
        stdin: bool,
        /// Replace skills that are already installed
        #[arg(long)]
        overwrite: bool,
        /// Preview the import without writing files
        #[arg(long)]
        dry_run: bool,
    },
    /// Export one skill or every installed skill as shareable JSON
    Export {
        /// Skill name to export
        name: Option<String>,
        /// Export every available skill as a bundle
        #[arg(long)]
        all: bool,
        /// Write the JSON to this file instead of stdout
        #[arg(long)]
        out: Option<PathBuf>,
    },
}

#[derive(Subcommand, Debug)]
#[allow(clippy::large_enum_variant)]
enum AdapterCmd {
    /// List discovered headless tools on this host
    List,
    /// Save a host binary path into <home>/adapters.json
    Set {
        /// Adapter name, e.g. blender or browser
        name: String,
        /// Absolute path to the tool binary
        binary_path: PathBuf,
    },
    /// Remove a saved adapter binary override
    Unset {
        /// Adapter name, e.g. blender or browser
        name: String,
    },
    /// Run a headless adapter tool
    Run {
        /// Tool name, e.g. headless_browser_dump_dom
        tool: String,
        /// JSON object of tool arguments
        #[arg(long)]
        json: Option<String>,
        #[arg(long)]
        url: Option<String>,
        #[arg(long)]
        html_path: Option<String>,
        /// Output path inside the session VFS
        #[arg(long)]
        output: Option<String>,
        /// Also write screenshot/dump_dom/pdf output to this host path. Must be
        /// inside the session workspace, the current directory or a registered
        /// mount (no `..` or symlink escapes). For headless_browser_interact use
        /// the step field output_host instead.
        #[arg(long = "output-host")]
        output_host: Option<String>,
        /// Serve requests matching a URL pattern from a local file, as
        /// pattern=path (repeatable). path is a VFS path or mounts/<alias>/...
        /// e.g. --override-urls '*://example.com/app.js=local/app.js'
        #[arg(
            long = "override-urls",
            visible_aliases = ["route","override"],
            value_name = "PATTERN=PATH"
        )]
        override_urls: Vec<String>,
        #[arg(long)]
        scene: Option<String>,
        #[arg(long)]
        script: Option<String>,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        snapshot: bool,
        /// Whole-call timeout in milliseconds, honored end to end (launch,
        /// navigation, waits, screenshots). Default 30000.
        #[arg(long)]
        timeout_ms: Option<u64>,
        /// Use Chrome GPU / hardware acceleration
        #[arg(long)]
        gpu: bool,
        /// Extra fixed wait after navigation, in milliseconds (default 0)
        #[arg(long)]
        wait_ms: Option<u64>,
        /// Navigation completion point: domcontentloaded, load, or networkidle
        #[arg(long)]
        wait_until: Option<String>,
        /// Screenshot or interact viewport width
        #[arg(long)]
        width: Option<u32>,
        /// Screenshot or interact viewport height
        #[arg(long)]
        height: Option<u32>,
        /// Device scale factor for screenshots
        #[arg(long)]
        device_scale_factor: Option<f64>,
        /// JavaScript to run before page scripts on every navigation
        #[arg(long, visible_alias = "hook-js")]
        init_script: Option<String>,
        #[arg(long)]
        storage_in: Option<String>,
        #[arg(long)]
        storage_out: Option<String>,
        #[arg(long)]
        screenshot: Option<String>,
        #[arg(long)]
        preset: Option<String>,
        #[arg(long)]
        url_param: Option<String>,
        #[arg(long, value_delimiter = ',')]
        track_events: Vec<String>,
        /// JSON array of interactive browser steps including sample, save_storage and restore_storage.
        /// screenshot, dump_dom and save_storage take output (session VFS path) and/or
        /// output_host (host path inside the workspace, current directory or a mount)
        #[arg(long)]
        steps: Option<String>,
        /// AI-native headless speed mode
        #[arg(long = "ai-fast")]
        ai_fast: bool,
        /// Force SwiftShader even on Windows software rendering
        #[arg(long)]
        swiftshader: bool,
        /// Linux CPU renderer: swiftshader, vrooom, or auto (default: VROOOM when usable without a hardware GPU, otherwise SwiftShader)
        #[arg(long = "cpu-renderer")]
        cpu_renderer: Option<String>,
        /// Use a brand-new empty browser profile for this run
        #[arg(long = "fresh-profile")]
        fresh_profile: bool,
        /// Block audio, video, and font downloads
        #[arg(long = "block-media")]
        block_media: bool,
        /// Extra URL patterns to block, e.g. *://example.com/editor.js
        #[arg(long = "block-urls", num_args = 1..)]
        block_urls: Vec<String>,
        /// Return browser console messages and uncaught page errors
        #[arg(long)]
        console_log: bool,
        /// Report failed requests (true), all requests (all), or disable (false)
        #[arg(long, num_args=0..=1, default_missing_value="true", value_parser=["true","all","false"])]
        network_log: Option<String>,
        /// Return partial results successfully after this many milliseconds
        #[arg(long)]
        max_ms: Option<u64>,
        /// Extra allowlisted Chrome switch, repeat for each switch
        #[arg(long, allow_hyphen_values = true)]
        chrome_args: Vec<String>,
        /// Disable browser vsync and frame rate limits for FPS measurements
        #[arg(long)]
        uncapped_fps: bool,
        /// Allow media autoplay without a user gesture
        #[arg(long)]
        autoplay: bool,
        /// Wait until two consecutive frames match instead of a fixed sleep
        #[arg(long = "wait-stable")]
        wait_stable: bool,
        /// Include phase timings in the JSON result
        #[arg(long)]
        timings: bool,
        /// Keep a named live tab open between calls
        #[arg(long)]
        tab: Option<String>,
        /// Reuse a live tab that is already on this URL
        #[arg(long = "reuse-tab")]
        reuse_tab: bool,
        /// Reload even when the live tab is already on this URL
        #[arg(long = "force-reload")]
        force_reload: bool,
        /// Use learned per-site speed settings (default on)
        #[arg(long)]
        auto: bool,
        /// Ignore learned per-site speed settings
        #[arg(long = "no-auto")]
        no_auto: bool,
        /// Forward this call to the warm background browser daemon
        #[arg(long)]
        daemon: bool,
        /// Single Blender frame
        #[arg(long, short = 'f')]
        frame: Option<i32>,
        #[arg(long)]
        frame_start: Option<i32>,
        #[arg(long)]
        frame_end: Option<i32>,
        /// Render a Blender animation range
        #[arg(long, short = 'a')]
        animation: bool,
        /// Blender engine: EEVEE, CYCLES, or WORKBENCH
        #[arg(long)]
        engine: Option<String>,
        /// Blender Cycles device: OPTIX, CUDA, HIP, METAL, or CPU
        #[arg(long)]
        device: Option<String>,
        #[arg(last = true)]
        extra: Vec<String>,
    },
}

#[derive(Subcommand, Debug)]
enum MountCmd {
    /// Show registered read-only host folders
    List,
    /// Register a read-only host folder
    Add { host_path: PathBuf, alias: String },
    /// Remove a registered read-only host folder
    Remove { alias: String },
}

#[derive(Subcommand, Debug)]
enum VfsCmd {
    Read {
        path: String,
    },
    Write {
        path: String,
        /// File contents. Optional when --from-file or --stdin is used.
        content: Option<String>,
        /// Read the file contents from a host path
        #[arg(long)]
        from_file: Option<PathBuf>,
        /// Read the file contents from standard input
        #[arg(long)]
        stdin: bool,
    },
    Append {
        path: String,
        content: String,
    },
    Delete {
        path: String,
    },
    List {
        path: Option<String>,
    },
    Glob {
        pattern: String,
    },
    Search {
        query: String,
        pattern: Option<String>,
    },
    Stat {
        path: String,
    },
    Diff {
        left: String,
        right: String,
    },
}

#[derive(Subcommand, Debug)]
enum SnapCmd {
    Create { name: Option<String> },
    List,
    Diff { left: String, right: Option<String> },
    Rollback { id: String },
}

/// Running `osminiai` with no subcommand opens the visual dashboard.
fn resolved_command(command: Option<Commands>) -> Commands {
    command.unwrap_or(Commands::Ui {
        port: 7777,
        bind: "127.0.0.1".to_string(),
        no_open: false,
        browser: false,
        no_mini: false,
        no_update_check: false,
    })
}

async fn run_ui(
    home: &std::path::Path,
    memory_only: bool,
    session: &str,
    mount_ro: &[String],
    port: u16,
    bind: String,
    no_open: bool,
    browser: bool,
    no_mini: bool,
    no_update_check: bool,
) -> osminiai::Result<()> {
    let kernel = boot(home, memory_only, session, mount_ro).await?;
    kernel.enable_warm_browser();
    let shutdown = kernel.clone();
    let bind = ui_bind(&bind, port)?;
    let open_browser = if cfg!(windows) {
        browser && !no_open
    } else {
        !no_open
    };
    let result = serve_with(
        kernel,
        ServeOptions {
            bind,
            open_browser,
            fallback_ports: true,
            dashboard_banner: true,
            launch_mini: osminiai::companion::should_launch_desktop(no_mini),
            check_updates: !no_update_check && !osminiai::updater::env_disables_update(),
            idle_timeout_secs: None,
            ready_tx: None,
            native_focus: None,
        },
    )
    .await;
    shutdown.shutdown_warm_browser().await;
    result
}

#[derive(Subcommand, Debug)]
enum CompanionAction {
    /// Forward agent progress from stdin, a growing file, or a wrapped command
    Watch(watch::Args),
    /// Show a message until it expires or is replaced
    Say {
        message: String,
        #[arg(long)]
        agent: Option<String>,
        #[arg(long, default_value = "working", value_parser = ["working", "done", "idle", "error"])]
        state: String,
        #[arg(long)]
        ttl: Option<u64>,
    },
    /// Clear one agent or all external messages
    Clear {
        #[arg(long)]
        agent: Option<String>,
    },
    /// Show current speech and reporting agents
    Status,
}

async fn companion_command(
    home: PathBuf,
    url: Option<String>,
    token: Option<String>,
    action: CompanionAction,
    json: bool,
) -> osminiai::Result<i32> {
    use reqwest::Method;
    use serde_json::json;
    let (method, body) = match action {
        CompanionAction::Watch(args) => return watch::run(args, home, url, token).await,
        CompanionAction::Say {
            message,
            agent,
            state,
            ttl,
        } => (
            Method::POST,
            json!({"agent":agent,"message":message,"state":state,"ttl_secs":ttl}),
        ),
        CompanionAction::Clear { agent } => (Method::DELETE, json!({"agent":agent})),
        CompanionAction::Status => (Method::GET, json!({})),
    };
    let data =
        osminiai::companion::discovery::request_with_token(url, home, method, body, token).await?;
    if json {
        println!("{data}");
    } else {
        println!(
            "{} (port {})  working={} talking={}\n{}",
            data["url"].as_str().unwrap_or_default(),
            data["port"],
            data["working"],
            data["talking"],
            data["speech"].as_str().unwrap_or_default()
        );
        if let Some(agents) = data["external_agents"].as_array() {
            for entry in agents {
                println!(
                    "{} [{} · {}s] {}",
                    entry["agent"].as_str().unwrap_or_default(),
                    entry["state"].as_str().unwrap_or_default(),
                    entry["expires_in_secs"],
                    entry["message"].as_str().unwrap_or_default()
                );
            }
        }
    }
    Ok(0)
}

pub async fn run() -> osminiai::Result<()> {
    #[cfg(windows)]
    if crate::updater::startup_repair().await {
        return Ok(());
    }
    crate::auto_update::startup().await;
    let mut matches = Cli::command().try_get_matches().unwrap_or_else(|e| {
        if e.use_stderr() && std::env::args_os().any(|s| s == "--json") {
            println!(
                "{}",
                serde_json::json!({"ok":false,"error":e.kind().to_string()})
            );
        }
        e.exit()
    });
    crate::updater::repair_stale_shipped_files_near_exe();
    // Only clap's declared command names are safe to record.
    let task = matches.subcommand().and_then(|(name, args)| match name {
        "usage" | "mcp" | "serve" | "ui" => None,
        _ => Some(match args.subcommand_name() {
            Some(child) => format!("{name} {child}"),
            None => name.to_owned(),
        }),
    });
    let mut cli = Cli::from_arg_matches_mut(&mut matches).unwrap_or_else(|e| e.exit());
    use crate::agent::cli::AgentCmd;
    cli.command = match cli.command {
        Some(Commands::Team {
            action:
                crate::companion::team::Action::Run {
                    task,
                    bot,
                    job_type,
                    model,
                    post,
                    pick_only,
                },
            json,
            ..
        }) => {
            let bot = Some(bot);
            Some(Commands::Agent {
                json,
                action: if pick_only {
                    AgentCmd::Pick {
                        task,
                        bot,
                        job_type,
                        model,
                    }
                } else {
                    AgentCmd::Bot {
                        task,
                        bot,
                        job_type,
                        model,
                        post,
                        team: true,
                    }
                },
            })
        }
        Some(Commands::Run {
            task: Some(task),
            bot,
            job_type,
            model,
            post_to_team,
            json,
            ..
        }) => Some(Commands::Agent {
            json,
            action: AgentCmd::Bot {
                task,
                bot,
                job_type,
                model,
                post: post_to_team,
                team: false,
            },
        }),
        other => other,
    };
    match cli.command {
        Some(Commands::Connect(o)) => return crate::connect::run(o, false),
        Some(Commands::Disconnect(o)) => return crate::connect::run(o, true),
        Some(Commands::Guide { format }) => {
            println!("{}", crate::guide::render(format == "json"));
            return Ok(());
        }
        Some(Commands::Update {
            ref auto,
            rollback,
            json,
            ..
        }) if auto.is_some() || rollback => {
            return crate::auto_update::control(auto.as_deref(), json);
        }
        _ => {}
    }
    let log_home = cli.home.clone().unwrap_or_else(default_home);
    if let Some(Commands::Watchdog { action, json }) = cli.command {
        return osminiai::watchdog::run(log_home, action, json).await;
    }
    if let Some(Commands::Servers { action, json }) = cli.command {
        // The server-link client is blocking; run it off the async runtime.
        return std::thread::spawn(move || osminiai::servers::run(log_home, action, json))
            .join()
            .unwrap_or_else(|_| Err(osminiai::OsMiniError::msg("servers command failed")));
    }
    if let Some(Commands::Team { action, json, yes }) = cli.command {
        // desktop.json may just be a discovery copy pointing to another home.
        let home = if log_home.join("team/history.json").is_file() {
            log_home
        } else {
            osminiai::config::host_home(cli.home.clone()).0
        };
        return osminiai::companion::team::run(home, cli.home.is_some(), action, json, yes)
            .await;
    }
    if let Some(Commands::Usage { action, .. }) = cli.command {
        return usage_log::run(log_home, action);
    }
    let timer = task.and_then(|name| usage_log::Timer::start(log_home, name));
    let mut code = 0;
    let result = run_command(cli, &mut code).await;
    if let Some(timer) = timer {
        timer.finish_with_error(
            if result.is_err() { 1 } else { code },
            result.as_ref().err(),
        );
    }
    if code != 0 {
        std::process::exit(code);
    }
    result
}

async fn run_command(cli: Cli, code: &mut i32) -> osminiai::Result<()> {
    let is_host = matches!(cli.command, Some(Commands::Host { .. }));
    // Refuse before touching anything else, including the app discovery file.
    if is_host && std::env::var_os(osminiai::native::AGENT_MARKER).is_some() {
        return Err(host_refused());
    }
    osminiai::updater::cleanup_leftover_old_binary();
    if maybe_handoff_to_desktop()? {
        return Ok(());
    }
    let home = if is_host {
        let (home, source) = osminiai::config::host_home(cli.home.clone());
        eprintln!(
            "osminiai host: editing {} ({})",
            home.display(),
            source.describe()
        );
        home
    } else {
        cli.home.clone().unwrap_or_else(default_home)
    };
    let announcement = announce::start(&cli, &home).await;
    let result = dispatch(cli, home, code).await;
    announce::finish(&announcement, result.is_ok() && *code == 0).await;
    result
}

async fn dispatch(cli: Cli, home: PathBuf, code: &mut i32) -> osminiai::Result<()> {
    match resolved_command(cli.command) {
        Commands::Team { .. }
        | Commands::Watchdog { .. }
        | Commands::Connect(_)
        | Commands::Disconnect(_)
        | Commands::Guide { .. }
        | Commands::Usage { .. }
        | Commands::Servers { .. } => unreachable!(),
        Commands::Host { mut action } => {
            if std::env::var_os(osminiai::native::AGENT_MARKER).is_some() {
                return Err(host_refused());
            }
            if let osminiai::host::Action::Secret { value, .. } = &mut action {
                std::io::stdin().read_line(value)?;
                value.truncate(value.trim_end_matches(['\r', '\n']).len());
            }
            if matches!(action, osminiai::host::Action::RemoteMcp { enabled: true }) {
                eprintln!("Plain HTTP shares the feed token. UPnP/PCP may expose this port to the internet. Disable forwarding and prefer Tailscale.");
            }
            let result = osminiai::host::admin(&home, action)?;
            println!("{}", serde_json::to_string_pretty(&result)?);
            Ok(())
        }
        Commands::Companion {
            action,
            url,
            token,
            json,
        } => {
            *code = companion_command(home, url, token, action, json).await?;
            Ok(())
        }
        Commands::Mcp => {
            let kernel = boot(&home, cli.memory_only, &cli.session, &cli.mount_ro).await?;
            kernel.enable_warm_browser();
            let result = McpServer::new(kernel.clone()).serve_stdio().await;
            kernel.shutdown_warm_browser().await;
            result
        }
        Commands::Serve {
            bind,
            open,
            idle_timeout_secs,
        } => {
            let kernel = boot(&home, cli.memory_only, &cli.session, &cli.mount_ro).await?;
            kernel.enable_warm_browser();
            if let Some(secs) = idle_timeout_secs {
                kernel.set_browser_idle_ms(secs.saturating_mul(1000).max(1));
            }
            let _ = osminiai::adapters::daemon::write_running_meta(
                &home,
                &bind,
                idle_timeout_secs.unwrap_or(0),
            );
            let shutdown = kernel.clone();
            let result = serve_with(
                kernel,
                ServeOptions {
                    bind,
                    open_browser: open,
                    fallback_ports: false,
                    dashboard_banner: open,
                    launch_mini: false,
                    check_updates: false,
                    idle_timeout_secs,
                    ready_tx: None,
                    native_focus: None,
                },
            )
            .await;
            if osminiai::adapters::daemon::load_daemon_meta(&home).map(|m| m.pid)
                == Some(std::process::id())
            {
                let _ = std::fs::remove_file(osminiai::adapters::daemon::daemon_path(&home));
            }
            shutdown.shutdown_warm_browser().await;
            result
        }
        Commands::Ui {
            port,
            bind,
            no_open,
            browser,
            no_mini,
            no_update_check,
        } => {
            run_ui(
                &home,
                cli.memory_only,
                &cli.session,
                &cli.mount_ro,
                port,
                bind,
                no_open,
                browser,
                no_mini || cli.no_mini,
                no_update_check || cli.no_update_check,
            )
            .await
        }
        Commands::Agent { action, json } => {
            let json = json || cli.agent_json;
            if !cli.memory_only {
                if let Some(url) = crate::companion::discovery::running_app_url_for_home(&home) {
                    return crate::agent::cli::forward(&url, action, json).await;
                }
            }
            let kernel = boot(&home, cli.memory_only, &cli.session, &cli.mount_ro).await?;
            crate::agent::cli::handle(kernel, action, json).await
        }
        Commands::Vfs { action } => {
            let kernel = boot(&home, cli.memory_only, &cli.session, &cli.mount_ro).await?;
            handle_vfs(&kernel, &cli.session, action)
        }
        Commands::Snapshot { action } => {
            let kernel = boot(&home, cli.memory_only, &cli.session, &cli.mount_ro).await?;
            handle_snap(&kernel, &cli.session, action).await
        }
        Commands::Run {
            wasm,
            wat,
            func,
            fuel,
            timeout_ms,
            cmd,
            ..
        } => {
            let kernel = boot(&home, cli.memory_only, &cli.session, &cli.mount_ro).await?;
            if let Some(path) = wasm.or(wat) {
                let bytes = std::fs::read(path)?;
                let result = kernel.wasm_run(
                    &cli.session,
                    &bytes,
                    &[],
                    &[],
                    func.as_deref(),
                    &[],
                    fuel,
                    timeout_ms,
                )?;
                print!("{}", result.stdout);
                eprint!("{}", result.stderr);
                if let Some(value) = result.result {
                    println!("{value}");
                }
                Ok(())
            } else if !cmd.is_empty() {
                let program = &cmd[0];
                let args = cmd[1..].to_vec();
                let result = kernel
                    .native_run(&cli.session, program, &args, timeout_ms)
                    .await?;
                print!("{}", result.stdout);
                eprint!("{}", result.stderr);
                *code = result.status;
                Ok(())
            } else {
                Err(osminiai::OsMiniError::Invalid(
                    "run requires --wasm/--wat or a command after --".into(),
                ))
            }
        }
        Commands::Adapters { action } => match *action {
            AdapterCmd::Set { name, binary_path } => {
                let cfg =
                    osminiai::adapters::discover::set_adapter_override(&home, &name, &binary_path)?;
                println!("{}", serde_json::to_string_pretty(&cfg)?);
                Ok(())
            }
            AdapterCmd::Unset { name } => {
                let cfg = osminiai::adapters::discover::unset_adapter_override(&home, &name)?;
                println!("{}", serde_json::to_string_pretty(&cfg)?);
                Ok(())
            }
            other => {
                handle_adapters(&home, cli.memory_only, &cli.session, &cli.mount_ro, other).await
            }
        },
        Commands::Mounts { action } => {
            let kernel = boot(&home, cli.memory_only, &cli.session, &cli.mount_ro).await?;
            handle_mounts(&kernel, action)
        }
        Commands::Bench { json, quick } => {
            let work_dir = home.join("bench");
            let binary = std::env::current_exe()?;
            let report = run_bench(BenchConfig {
                work_dir,
                binary,
                json,
                quick,
            })
            .await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                print!("{}", report.markdown);
            }
            Ok(())
        }
        Commands::Skills { action } => {
            if !cli.memory_only && cli.mount_ro.is_empty() {
                if let SkillCmd::Run {
                    name,
                    vars,
                    dry_run,
                } = &action
                {
                    if let Some(url) = crate::companion::discovery::running_app_url_for_home(&home)
                    {
                        return forward_skill(&url, &cli.session, name, vars, *dry_run).await;
                    }
                }
            }
            let kernel = boot(&home, cli.memory_only, &cli.session, &cli.mount_ro).await?;
            handle_skills(&kernel, &cli.session, action).await
        }
        Commands::Tools { action } => {
            let kernel = boot(&home, cli.memory_only, &cli.session, &cli.mount_ro).await?;
            handle_tools(&kernel, action).await
        }
        Commands::Setup {
            uninstall,
            shortcut,
            autostart,
            voice,
            json,
            ..
        } => setup::run(&home, shortcut, autostart, voice, json, uninstall).await,
        Commands::Update {
            check, json, force, ..
        } => {
            if json {
                let hub = osminiai::updater::UpdateHub::new(home.clone(), false);
                let status = if check {
                    hub.check_now().await?
                } else {
                    hub.install_latest_with_options(force).await?
                };
                println!("{}", serde_json::json!({"ok":true,"status":status}));
                Ok(())
            } else {
                osminiai::updater::run_cli_update_with_options(&home, check, force).await
            }
        }
        Commands::Doctor { json } => {
            let mut report = osminiai::doctor::report().await?;
            setup::checks(&home, &mut report).await;
            if report["ok"] != true {
                *code = 1;
            }
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                print!("{}", osminiai::doctor::human_report(&report));
                for check in report["checks"].as_array().into_iter().flatten() {
                    if check["ok"] == false {
                        println!(
                            "{} — {}",
                            check["name"].as_str().unwrap_or_default(),
                            check["fix"].as_str().unwrap_or_default()
                        );
                    }
                }
            }
            Ok(())
        }
        Commands::Browser { action } => {
            handle_browser(&home, cli.memory_only, &cli.session, &cli.mount_ro, action).await
        }
        Commands::Visual { action } => handle_visual(action),
        Commands::Record { action } => {
            let kernel = boot(&home, cli.memory_only, &cli.session, &cli.mount_ro).await?;
            handle_record(&kernel, action)
        }
        Commands::Ai { action } => {
            let kernel = boot(&home, cli.memory_only, &cli.session, &cli.mount_ro).await?;
            handle_ai(&kernel, action).await
        }
        Commands::Demo { interactive } => {
            let demo_home = if home.ends_with(".osminiai") {
                home.join("demo")
            } else {
                home
            };
            let kernel = Kernel::boot(demo_config(demo_home)).await?;
            run_demo(&kernel, interactive).await?;
            Ok(())
        }
    }
}

fn host_refused() -> osminiai::OsMiniError {
    osminiai::OsMiniError::Permission("host settings unavailable to agent commands".into())
}

fn maybe_handoff_to_desktop() -> osminiai::Result<bool> {
    let args_len = std::env::args_os().count();
    let Ok(cli_exe) = std::env::current_exe() else {
        return Ok(false);
    };
    let desktop = osminiai::desktop::desktop_exe_beside(&cli_exe);
    match osminiai::desktop::desktop_handoff_decision(args_len, desktop.as_deref()) {
        osminiai::desktop::DesktopHandoff::Skip => {
            #[cfg(target_os = "linux")]
            if let Some(notice) = osminiai::desktop::linux_missing_desktop_binary_notice(
                args_len,
                desktop.as_deref(),
                osminiai::desktop::linux_display_available(),
            ) {
                eprintln!("{notice}");
            }
            Ok(false)
        }
        osminiai::desktop::DesktopHandoff::Fallback(message) => {
            eprintln!("{message}");
            Ok(false)
        }
        osminiai::desktop::DesktopHandoff::Launch => {
            let Some(desktop) = desktop else {
                return Ok(false);
            };
            if desktop
                .file_name()
                .zip(cli_exe.file_name())
                .is_some_and(|(a, b)| a.eq_ignore_ascii_case(b))
            {
                return Ok(false);
            }
            match osminiai::desktop::launch_desktop_detached(&desktop) {
                Ok(()) => Ok(true),
                Err(err) if cfg!(target_os = "linux") => {
                    eprintln!(
                        "{}",
                        osminiai::desktop::linux_desktop_launch_failed_message(&err)
                    );
                    Ok(false)
                }
                Err(err) => Err(err.into()),
            }
        }
    }
}

async fn boot(
    home: &std::path::Path,
    memory_only: bool,
    session: &str,
    mount_ro: &[String],
) -> osminiai::Result<Kernel> {
    let mut cfg = KernelConfig::new(home.to_path_buf());
    cfg.memory_only = memory_only;
    cfg.default_session = session.to_string();
    let kernel = Kernel::boot(cfg).await?;
    kernel.ensure_session(session, Capabilities::all())?;
    for spec in mount_ro {
        let (host, alias) = osminiai::mounts::parse_mount_ro(spec)?;
        kernel.mount_add(&host.display().to_string(), &alias, false)?;
    }
    Ok(kernel)
}

fn handle_mounts(kernel: &Kernel, action: MountCmd) -> osminiai::Result<()> {
    match action {
        MountCmd::List => {
            println!("{}", serde_json::to_string_pretty(&kernel.mounts_list())?);
        }
        MountCmd::Add { host_path, alias } => {
            let mount = kernel.mount_add(&host_path.display().to_string(), &alias, true)?;
            println!("{}", serde_json::to_string_pretty(&mount)?);
        }
        MountCmd::Remove { alias } => {
            let mount = kernel.mount_remove(&alias, true)?;
            println!("{}", serde_json::to_string_pretty(&mount)?);
        }
    }
    Ok(())
}

fn handle_vfs(kernel: &Kernel, session: &str, action: VfsCmd) -> osminiai::Result<()> {
    match action {
        VfsCmd::Read { path } => {
            let bytes = kernel.vfs_read(session, &path)?;
            print!("{}", String::from_utf8_lossy(&bytes));
        }
        VfsCmd::Write {
            path,
            content,
            from_file,
            stdin,
        } => {
            let bytes = read_write_payload(content, from_file, stdin)?;
            kernel.vfs_write(session, &path, &bytes)?;
        }
        VfsCmd::Append { path, content } => {
            kernel.vfs_append(session, &path, content.as_bytes())?
        }
        VfsCmd::Delete { path } => kernel.vfs_delete(session, &path)?,
        VfsCmd::List { path } => {
            let entries = kernel.vfs_list(session, path.as_deref().unwrap_or("."))?;
            println!("{}", serde_json::to_string_pretty(&entries)?);
        }
        VfsCmd::Glob { pattern } => {
            for hit in kernel.vfs_glob(session, &pattern)? {
                println!("{hit}");
            }
        }
        VfsCmd::Search { query, pattern } => {
            let hits =
                kernel.vfs_search(session, pattern.as_deref().unwrap_or("**"), Some(&query))?;
            println!("{}", serde_json::to_string_pretty(&hits)?);
        }
        VfsCmd::Stat { path } => {
            println!(
                "{}",
                serde_json::to_string_pretty(&kernel.vfs_stat(session, &path)?)?
            );
        }
        VfsCmd::Diff { left, right } => {
            print!("{}", kernel.vfs_diff(session, &left, &right)?);
        }
    }
    Ok(())
}

async fn handle_adapters(
    home: &std::path::Path,
    memory_only: bool,
    session: &str,
    mount_ro: &[String],
    action: AdapterCmd,
) -> osminiai::Result<()> {
    match action {
        AdapterCmd::List => {
            let kernel = boot(home, memory_only, session, mount_ro).await?;
            println!("{}", serde_json::to_string_pretty(&kernel.adapters_list())?);
        }
        AdapterCmd::Set { .. } | AdapterCmd::Unset { .. } => {
            unreachable!("adapter set/unset are handled before kernel boot");
        }
        AdapterCmd::Run {
            tool,
            json,
            url,
            html_path,
            output,
            output_host,
            override_urls,
            scene,
            script,
            name,
            snapshot,
            timeout_ms,
            gpu,
            wait_ms,
            wait_until,
            width,
            height,
            device_scale_factor,
            init_script,
            storage_in,
            storage_out,
            screenshot,
            preset,
            url_param,
            track_events,
            steps,
            ai_fast,
            swiftshader,
            cpu_renderer,
            fresh_profile,
            block_media,
            console_log,
            network_log,
            max_ms,
            chrome_args,
            uncapped_fps,
            autoplay,
            block_urls,
            wait_stable,
            timings,
            tab,
            reuse_tab,
            force_reload,
            auto,
            no_auto,
            daemon,
            frame,
            frame_start,
            frame_end,
            animation,
            engine,
            device,
            extra,
        } => {
            let mut args = if let Some(raw) = json {
                serde_json::from_str(&raw)?
            } else {
                serde_json::json!({})
            };
            if let Some(obj) = args.as_object_mut() {
                if let Some(url) = url {
                    obj.insert("url".into(), serde_json::Value::String(url));
                }
                if let Some(html_path) = html_path {
                    obj.insert("html_path".into(), serde_json::Value::String(html_path));
                }
                if let Some(output) = output {
                    obj.insert("output".into(), serde_json::Value::String(output));
                }
                if let Some(output_host) = output_host {
                    obj.insert("output_host".into(), serde_json::Value::String(output_host));
                }
                if !override_urls.is_empty() {
                    let mut rules = Vec::new();
                    for spec in &override_urls {
                        let rule = osminiai::adapters::cdp::parse_override_spec(spec)?;
                        rules.push(serde_json::json!({"pattern": rule.pattern, "path": rule.path}));
                    }
                    let mut merged = match obj.remove("intercept") {
                        None => vec![],
                        Some(serde_json::Value::Array(items)) => items,
                        Some(raw) => osminiai::adapters::cdp::parse_overrides(
                            &serde_json::json!({"intercept":raw}),
                        )?
                        .into_iter()
                        .map(|r| serde_json::json!({"pattern":r.pattern,"path":r.path}))
                        .collect(),
                    };
                    merged.extend(rules);
                    obj.insert("intercept".into(), serde_json::Value::Array(merged));
                }
                for (key, value) in [
                    ("state_in", storage_in),
                    ("state_out", storage_out),
                    ("screenshot_path", screenshot),
                    ("preset", preset),
                    ("url_param", url_param),
                ] {
                    if let Some(v) = value {
                        obj.insert(key.into(), serde_json::json!(v));
                    }
                }
                if !track_events.is_empty() {
                    obj.insert("track_events".into(), serde_json::json!(track_events));
                }
                if let Some(scene) = scene {
                    obj.insert("scene".into(), serde_json::Value::String(scene));
                }
                if let Some(script) = script {
                    obj.insert("script".into(), serde_json::Value::String(script));
                }
                if let Some(name) = name {
                    obj.insert("name".into(), serde_json::Value::String(name));
                }
                if snapshot {
                    obj.insert("snapshot".into(), serde_json::Value::Bool(true));
                }
                if let Some(timeout_ms) = timeout_ms {
                    obj.insert("timeout_ms".into(), serde_json::json!(timeout_ms));
                }
                if gpu {
                    obj.insert("gpu".into(), serde_json::Value::Bool(true));
                }
                if let Some(wait_ms) = wait_ms {
                    obj.insert("wait_ms".into(), serde_json::json!(wait_ms));
                }
                if let Some(wait_until) = wait_until {
                    obj.insert("wait_until".into(), serde_json::Value::String(wait_until));
                }
                if let Some(width) = width {
                    obj.insert("width".into(), serde_json::json!(width));
                }
                if let Some(height) = height {
                    obj.insert("height".into(), serde_json::json!(height));
                }
                if let Some(device_scale_factor) = device_scale_factor {
                    obj.insert(
                        "device_scale_factor".into(),
                        serde_json::json!(device_scale_factor),
                    );
                }
                if let Some(init_script) = init_script {
                    obj.insert("init_script".into(), serde_json::Value::String(init_script));
                }
                if let Some(steps) = steps {
                    obj.insert("steps".into(), serde_json::from_str(&steps)?);
                }
                if ai_fast {
                    obj.insert("ai_fast".into(), serde_json::Value::Bool(true));
                }
                if swiftshader {
                    obj.insert("swiftshader".into(), serde_json::Value::Bool(true));
                }
                if let Some(raw) = cpu_renderer {
                    // Validates and normalizes; a bad value fails with the
                    // valid values listed. The CLI flag overrides any
                    // cpu_renderer value coming from --json.
                    let choice = osminiai::adapters::vrooom::parse_cpu_renderer(&raw)?;
                    obj.insert(
                        "cpu_renderer".into(),
                        serde_json::Value::String(choice.as_str().to_string()),
                    );
                }
                if fresh_profile {
                    obj.insert("fresh_profile".into(), serde_json::Value::Bool(true));
                }
                if block_media {
                    obj.insert("block_media".into(), serde_json::Value::Bool(true));
                }
                if console_log {
                    obj.insert("console_log".into(), true.into());
                }
                if uncapped_fps {
                    obj.insert("uncapped_fps".into(), true.into());
                }
                if autoplay {
                    obj.insert("autoplay".into(), true.into());
                }
                if let Some(ms) = max_ms {
                    obj.insert("max_ms".into(), ms.into());
                }
                if !chrome_args.is_empty() {
                    obj.insert("chrome_args".into(), serde_json::json!(chrome_args));
                }
                if let Some(mode) = network_log {
                    obj.insert(
                        "network_log".into(),
                        if mode == "all" {
                            mode.into()
                        } else {
                            (mode == "true").into()
                        },
                    );
                }
                if !block_urls.is_empty() {
                    obj.insert(
                        "block_urls".into(),
                        serde_json::Value::Array(
                            block_urls
                                .into_iter()
                                .map(serde_json::Value::String)
                                .collect(),
                        ),
                    );
                }
                if wait_stable {
                    obj.insert("wait_stable".into(), serde_json::Value::Bool(true));
                }
                if timings {
                    obj.insert("timings".into(), serde_json::Value::Bool(true));
                }
                if let Some(tab) = tab {
                    obj.insert("tab".into(), serde_json::Value::String(tab));
                }
                if reuse_tab {
                    obj.insert("reuse_tab".into(), serde_json::Value::Bool(true));
                }
                if force_reload {
                    obj.insert("force_reload".into(), serde_json::Value::Bool(true));
                }
                if auto {
                    obj.insert("auto".into(), serde_json::Value::Bool(true));
                }
                if no_auto {
                    obj.insert("no_auto".into(), serde_json::Value::Bool(true));
                    obj.insert("auto".into(), serde_json::Value::Bool(false));
                }
                if daemon {
                    obj.insert("daemon".into(), serde_json::Value::Bool(true));
                }
                if let Some(frame) = frame {
                    obj.insert("frame".into(), serde_json::json!(frame));
                }
                if let Some(frame_start) = frame_start {
                    obj.insert("frame_start".into(), serde_json::json!(frame_start));
                }
                if let Some(frame_end) = frame_end {
                    obj.insert("frame_end".into(), serde_json::json!(frame_end));
                }
                if animation {
                    obj.insert("animation".into(), serde_json::Value::Bool(true));
                }
                if let Some(engine) = engine {
                    obj.insert("engine".into(), serde_json::Value::String(engine));
                }
                if let Some(device) = device {
                    obj.insert("device".into(), serde_json::Value::String(device));
                }
                if !extra.is_empty() {
                    obj.insert(
                        "args".into(),
                        serde_json::Value::Array(
                            extra.into_iter().map(serde_json::Value::String).collect(),
                        ),
                    );
                }
            }
            if is_browser_tool(&tool) && osminiai::adapters::daemon::daemon_requested(&args, home) {
                let meta = osminiai::adapters::daemon::ensure_daemon(
                    home,
                    osminiai::adapters::daemon::DEFAULT_DAEMON_IDLE_SECS,
                )
                .await?;
                let result =
                    osminiai::adapters::daemon::forward_adapter_run(&meta, session, &tool, args)
                        .await?;
                println!("{}", serde_json::to_string_pretty(&result)?);
            } else {
                let kernel = boot(home, memory_only, session, mount_ro).await?;
                let result = kernel
                    .adapter_run_with_cli_timer(session, &tool, args)
                    .await?;
                println!("{}", serde_json::to_string_pretty(&result)?);
            }
        }
    }
    Ok(())
}

fn read_write_payload(
    content: Option<String>,
    from_file: Option<PathBuf>,
    stdin: bool,
) -> osminiai::Result<Vec<u8>> {
    let sources = content.is_some() as u8 + from_file.is_some() as u8 + stdin as u8;
    if sources != 1 {
        return Err(osminiai::OsMiniError::Invalid(
            "vfs write needs exactly one of: content, --from-file, or --stdin".into(),
        ));
    }
    if let Some(content) = content {
        return Ok(content.into_bytes());
    }
    if let Some(path) = from_file {
        return Ok(std::fs::read(path)?);
    }
    use std::io::Read;
    let mut buf = Vec::new();
    std::io::stdin().read_to_end(&mut buf)?;
    Ok(buf)
}

async fn handle_tools(kernel: &Kernel, action: ToolCmd) -> osminiai::Result<()> {
    match action {
        ToolCmd::Catalog => {
            println!("{}", serde_json::to_string_pretty(&kernel.tools_catalog())?);
        }
        ToolCmd::List => {
            println!("{}", serde_json::to_string_pretty(&kernel.tools_list())?);
        }
        ToolCmd::Install {
            names,
            url,
            sha256,
            bin,
            system,
            dry_run,
            allow_http,
        } => {
            if names.len() > 1 && (url.is_some() || sha256.is_some() || bin.is_some()) {
                return Err(osminiai::OsMiniError::Invalid(
                    "--url, --sha256, and --bin apply to a single tool install".into(),
                ));
            }
            let mut results = Vec::new();
            let mut failures = Vec::new();
            for name in &names {
                match kernel
                    .tools_install(osminiai::tools::InstallRequest {
                        name: name.clone(),
                        url: url.clone(),
                        sha256: sha256.clone(),
                        bin: bin.clone(),
                        system,
                        dry_run,
                        allow_http,
                        cli_system_flag: system,
                    })
                    .await
                {
                    Ok(result) => {
                        if names.len() > 1 {
                            let status = if result.dry_run { "dry-run ok" } else { "ok" };
                            println!("{name}: {status}");
                            if let Some(url) = &result.url {
                                println!("  url: {url}");
                            }
                            if let Some(sha256) = &result.sha256 {
                                println!("  sha256: {sha256}");
                            }
                            if let Some(binary) = &result.binary {
                                println!("  binary: {binary}");
                            }
                            if let Some(command) = &result.command {
                                println!("  command: {}", command.join(" "));
                            }
                        }
                        results.push(result);
                    }
                    Err(err) => {
                        if names.len() > 1 {
                            println!("{name}: error: {err}");
                        }
                        failures.push(format!("{name}: {err}"));
                    }
                }
            }
            if names.len() == 1 {
                if let Some(err) = failures.first() {
                    return Err(osminiai::OsMiniError::Other(err.clone()));
                }
                println!("{}", serde_json::to_string_pretty(&results[0])?);
            } else {
                let summary = serde_json::json!({
                    "ok": failures.is_empty(),
                    "dry_run": dry_run,
                    "requested": names,
                    "installed": results.iter().filter(|item| item.ok && !item.dry_run).count(),
                    "resolved": results.len(),
                    "failed": failures.len(),
                    "results": results,
                    "errors": failures,
                });
                println!("summary: {} ok, {} failed", results.len(), failures.len());
                println!("{}", serde_json::to_string_pretty(&summary)?);
                if !failures.is_empty() {
                    return Err(osminiai::OsMiniError::Other(format!(
                        "{} tool install(s) failed",
                        failures.len()
                    )));
                }
            }
        }
        ToolCmd::Remove { name } => {
            let tool = kernel.tools_remove(&name)?;
            println!("{}", serde_json::to_string_pretty(&tool)?);
        }
    }
    Ok(())
}

fn skill_vars(
    vars: &[String],
) -> osminiai::Result<std::collections::BTreeMap<String, serde_json::Value>> {
    vars.iter()
        .map(|raw| osminiai::skills::parse_var_flag(raw))
        .collect()
}

async fn forward_skill(
    url: &str,
    session: &str,
    name: &str,
    vars: &[String],
    dry_run: bool,
) -> osminiai::Result<()> {
    #[derive(serde::Deserialize)]
    struct Reply {
        result: Option<osminiai::skills::SkillRunResult>,
        error: Option<String>,
    }

    let vars = skill_vars(vars)?;
    osminiai::skills::validate_skill_name(name)?;
    // AI steps can take minutes. Never replay a POST, even if its reply is lost.
    let response = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .build()?
        .post(format!("{url}/v1/skills/{name}/run"))
        .json(&serde_json::json!({"session":session,"ensure_session":true,"vars":vars,"dry_run":dry_run}))
        .send().await?;
    let status = response.status();
    let reply: Reply = response.json().await?;
    if let Some(error) = reply.error {
        return Err(osminiai::OsMiniError::Other(error));
    }
    match reply.result {
        Some(result) if status.is_success() => print_skill_result(name, result),
        _ => Err(osminiai::OsMiniError::Other(format!(
            "Unexpected skill response ({status})"
        ))),
    }
}

fn print_skill_result(
    name: &str,
    result: osminiai::skills::SkillRunResult,
) -> osminiai::Result<()> {
    println!("{}", serde_json::to_string_pretty(&result)?);
    if !result.ok {
        return Err(osminiai::OsMiniError::Other(
            result
                .error
                .unwrap_or_else(|| format!("skill {name} failed")),
        ));
    }
    Ok(())
}

async fn handle_skills(kernel: &Kernel, session: &str, action: SkillCmd) -> osminiai::Result<()> {
    match action {
        SkillCmd::List => {
            println!("{}", serde_json::to_string_pretty(&kernel.skills_list()?)?);
        }
        SkillCmd::Show { name } => {
            println!(
                "{}",
                serde_json::to_string_pretty(&kernel.skills_get(&name)?)?
            );
        }
        SkillCmd::Add {
            path,
            from_file,
            stdin,
        } => {
            let raw = read_skill_payload(path, from_file, stdin)?;
            let record = kernel.skills_save_json(&String::from_utf8_lossy(&raw))?;
            println!("{}", serde_json::to_string_pretty(&record)?);
        }
        SkillCmd::Remove { name } => {
            let record = kernel.skills_remove(&name)?;
            println!("{}", serde_json::to_string_pretty(&record)?);
        }
        SkillCmd::Run {
            name,
            vars,
            dry_run,
        } => {
            let result = kernel
                .skills_run(session, &name, skill_vars(&vars)?, dry_run)
                .await?;
            print_skill_result(&name, result)?;
        }
        SkillCmd::Import {
            path,
            stdin,
            overwrite,
            dry_run,
        } => {
            let result = if stdin {
                if path.is_some() {
                    return Err(osminiai::OsMiniError::Invalid(
                        "skills import needs a path or --stdin, not both".into(),
                    ));
                }
                use std::io::Read;
                let mut buf = String::new();
                std::io::stdin().read_to_string(&mut buf)?;
                kernel.skills_import_json(&buf, overwrite, dry_run)
            } else if let Some(path) = path {
                kernel.skills_import_path(&path, overwrite, dry_run)?
            } else {
                return Err(osminiai::OsMiniError::Invalid(
                    "skills import needs a path or --stdin".into(),
                ));
            };
            println!("{}", serde_json::to_string_pretty(&result)?);
            if !result.errors.is_empty() && result.imported.is_empty() {
                return Err(osminiai::OsMiniError::Invalid("skill import failed".into()));
            }
        }
        SkillCmd::Export { name, all, out } => {
            if all && name.is_some() {
                return Err(osminiai::OsMiniError::Invalid(
                    "skills export needs a name or --all, not both".into(),
                ));
            }
            if !all && name.is_none() {
                return Err(osminiai::OsMiniError::Invalid(
                    "skills export needs a skill name or --all".into(),
                ));
            }
            let exported = kernel.skills_export(if all { None } else { name.as_deref() })?;
            let pretty = serde_json::to_string_pretty(&exported)?;
            if let Some(path) = out {
                std::fs::write(path, pretty + "\n")?;
            } else {
                println!("{pretty}");
            }
        }
    }
    Ok(())
}

fn read_skill_payload(
    path: Option<PathBuf>,
    from_file: Option<PathBuf>,
    stdin: bool,
) -> osminiai::Result<Vec<u8>> {
    let file = path.or(from_file);
    let sources = file.is_some() as u8 + stdin as u8;
    if sources != 1 {
        return Err(osminiai::OsMiniError::Invalid(
            "skills add needs a path, --from-file, or --stdin".into(),
        ));
    }
    if let Some(path) = file {
        return Ok(std::fs::read(path)?);
    }
    use std::io::Read;
    let mut buf = Vec::new();
    std::io::stdin().read_to_end(&mut buf)?;
    Ok(buf)
}

async fn handle_browser(
    home: &std::path::Path,
    memory_only: bool,
    session: &str,
    mount_ro: &[String],
    action: BrowserCmd,
) -> osminiai::Result<()> {
    match action {
        BrowserCmd::PageMap {
            target,
            html_path,
            timeout_ms,
            tab,
            reuse_tab,
            force_reload,
            auto,
            no_auto,
            daemon,
        } => {
            let mut args = serde_json::json!({});
            if html_path
                || !(target.starts_with("http://")
                    || target.starts_with("https://")
                    || target.starts_with("file:"))
            {
                args["html_path"] = serde_json::Value::String(target);
            } else {
                args["url"] = serde_json::Value::String(target);
            }
            if let Some(timeout_ms) = timeout_ms {
                args["timeout_ms"] = serde_json::json!(timeout_ms);
            }
            if let Some(tab) = tab {
                args["tab"] = serde_json::Value::String(tab);
            }
            if reuse_tab {
                args["reuse_tab"] = serde_json::Value::Bool(true);
            }
            if force_reload {
                args["force_reload"] = serde_json::Value::Bool(true);
            }
            if auto {
                args["auto"] = serde_json::Value::Bool(true);
            }
            if no_auto {
                args["no_auto"] = serde_json::Value::Bool(true);
                args["auto"] = serde_json::Value::Bool(false);
            }
            if daemon {
                args["daemon"] = serde_json::Value::Bool(true);
            }
            let result = if osminiai::adapters::daemon::daemon_requested(&args, home) {
                let meta = osminiai::adapters::daemon::ensure_daemon(
                    home,
                    osminiai::adapters::daemon::DEFAULT_DAEMON_IDLE_SECS,
                )
                .await?;
                osminiai::adapters::daemon::forward_adapter_run(
                    &meta,
                    session,
                    "headless_browser_page_map",
                    args,
                )
                .await?
            } else {
                let kernel = boot(home, memory_only, session, mount_ro).await?;
                kernel
                    .adapter_run(session, "headless_browser_page_map", args)
                    .await?
            };
            print!("{}", result.stdout);
            if !result.stdout.ends_with('\n') {
                println!();
            }
        }
        BrowserCmd::Profiles { clear, origin } => {
            let store = if clear || origin.is_some() {
                osminiai::adapters::site_profiles::clear_profiles(home, origin.as_deref())?
            } else {
                osminiai::adapters::site_profiles::load_profiles(home)
            };
            println!(
                "{}",
                serde_json::to_string_pretty(&osminiai::adapters::site_profiles::profiles_json(
                    &store
                ))?
            );
        }
        BrowserCmd::Tabs { close } => {
            let daemon_meta = osminiai::adapters::daemon::load_daemon_meta(home);
            let use_daemon = if let Some(meta) = daemon_meta.as_ref() {
                osminiai::adapters::daemon::daemon_healthy(meta).await
            } else {
                false
            };
            if let Some(name) = close {
                let args = serde_json::json!({ "tab": name });
                let result = if use_daemon {
                    osminiai::adapters::daemon::forward_adapter_run(
                        daemon_meta.as_ref().unwrap(),
                        session,
                        "headless_browser_close_tab",
                        args,
                    )
                    .await?
                } else {
                    let kernel = boot(home, memory_only, session, mount_ro).await?;
                    kernel
                        .adapter_run(session, "headless_browser_close_tab", args)
                        .await?
                };
                println!("{}", result.stdout);
            } else {
                let result = if use_daemon {
                    osminiai::adapters::daemon::forward_adapter_run(
                        daemon_meta.as_ref().unwrap(),
                        session,
                        "headless_browser_list_tabs",
                        serde_json::json!({}),
                    )
                    .await?
                } else {
                    let kernel = boot(home, memory_only, session, mount_ro).await?;
                    kernel
                        .adapter_run(session, "headless_browser_list_tabs", serde_json::json!({}))
                        .await?
                };
                println!("{}", result.stdout);
            }
        }
        BrowserCmd::Daemon { action } => match action {
            DaemonCmd::Start => {
                let meta = osminiai::adapters::daemon::ensure_daemon(
                    home,
                    osminiai::adapters::daemon::DEFAULT_DAEMON_IDLE_SECS,
                )
                .await?;
                println!("{}", serde_json::to_string_pretty(&meta)?);
            }
            DaemonCmd::Stop => {
                println!(
                    "{}",
                    serde_json::to_string_pretty(
                        &osminiai::adapters::daemon::stop_daemon(home).await?
                    )?
                );
            }
            DaemonCmd::Status => {
                println!(
                    "{}",
                    serde_json::to_string_pretty(
                        &osminiai::adapters::daemon::daemon_status(home).await
                    )?
                );
            }
            DaemonCmd::Auto { enable, disable } => {
                let mut settings = osminiai::adapters::daemon::load_settings(home);
                if enable {
                    settings.auto_daemon = true;
                }
                if disable {
                    settings.auto_daemon = false;
                }
                osminiai::adapters::daemon::save_settings(home, &settings)?;
                println!("{}", serde_json::to_string_pretty(&settings)?);
            }
        },
    }
    Ok(())
}

fn is_browser_tool(tool: &str) -> bool {
    tool.starts_with("headless_browser_")
}

fn handle_visual(action: VisualCmd) -> osminiai::Result<()> {
    match action {
        VisualCmd::Diff {
            before,
            after,
            overlay,
        } => {
            let report = osminiai::adapters::visual::visual_diff(
                &std::fs::read(&before)?,
                &std::fs::read(&after)?,
                overlay.is_some(),
            )?;
            if let (Some(path), Some(png)) = (overlay, report.overlay_png.as_ref()) {
                std::fs::write(path, png)?;
            }
            println!("{}", serde_json::to_string_pretty(&report)?);
        }
        VisualCmd::Check { image } => {
            let report = osminiai::adapters::visual::blank_frame_check(&std::fs::read(&image)?)?;
            println!("{}", serde_json::to_string_pretty(&report)?);
        }
    }
    Ok(())
}

fn handle_record(kernel: &Kernel, action: RecordCmd) -> osminiai::Result<()> {
    match action {
        RecordCmd::Start => {
            println!(
                "{}",
                serde_json::to_string_pretty(&kernel.recorder().start())?
            );
        }
        RecordCmd::Stop => {
            println!(
                "{}",
                serde_json::to_string_pretty(&kernel.recorder().stop())?
            );
        }
        RecordCmd::Status => {
            println!(
                "{}",
                serde_json::to_string_pretty(&kernel.recorder().status())?
            );
        }
        RecordCmd::Save { name, path } => {
            let path = path.unwrap_or_else(|| {
                osminiai::recorder::SessionRecorder::default_skill_path(
                    &kernel.config().home,
                    &name,
                )
            });
            let skill = kernel.recorder().export_to_path(&name, &path, None)?;
            let _ = kernel.skills_save(skill.clone());
            println!("{}", serde_json::to_string_pretty(&skill)?);
        }
    }
    Ok(())
}

async fn handle_ai(kernel: &Kernel, action: AiCmd) -> osminiai::Result<()> {
    match action {
        AiCmd::Status => {
            println!(
                "{}",
                serde_json::to_string_pretty(&kernel.local_ai().status().await)?
            );
        }
        AiCmd::Summarize { text } => {
            let text = text.unwrap_or_else(|| {
                kernel
                    .activity_recent(8)
                    .into_iter()
                    .map(|event| event.message)
                    .collect::<Vec<_>>()
                    .join("; ")
            });
            println!("{}", kernel.local_ai().summarize(&text).await);
        }
        AiCmd::Config {
            enable,
            disable,
            model,
            endpoint,
        } => {
            let mut config = kernel.local_ai().config();
            if enable {
                config.enabled = true;
            }
            if disable {
                config.enabled = false;
            }
            if let Some(model) = model {
                config.model = model;
            }
            if let Some(endpoint) = endpoint {
                config.endpoint = endpoint;
            }
            kernel.local_ai().save_config(&config)?;
            println!("{}", serde_json::to_string_pretty(&config)?);
        }
    }
    Ok(())
}

async fn handle_snap(kernel: &Kernel, session: &str, action: SnapCmd) -> osminiai::Result<()> {
    match action {
        SnapCmd::Create { name } => {
            let meta = kernel
                .snapshot_create_named(session, name.as_deref())
                .await?;
            println!("{}", serde_json::to_string_pretty(&meta)?);
        }
        SnapCmd::List => {
            println!(
                "{}",
                serde_json::to_string_pretty(&kernel.snapshot_list(session)?)?
            );
        }
        SnapCmd::Diff { left, right } => {
            let diff =
                kernel.snapshot_diff(session, &left, right.as_deref().unwrap_or("WORKSPACE"))?;
            println!("{}", serde_json::to_string_pretty(&diff)?);
        }
        SnapCmd::Rollback { id } => {
            let meta = kernel.snapshot_rollback(session, &id)?;
            println!("{}", serde_json::to_string_pretty(&meta)?);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::error::ErrorKind;
    use clap::Parser;

    #[test]
    fn command_tree() {
        Cli::command().debug_assert();
    }

    #[test]
    fn companion_arguments() {
        let cli = Cli::try_parse_from([
            "osminiai",
            "companion",
            "say",
            "Ready",
            "--agent",
            "Bot",
            "--state",
            "done",
            "--ttl",
            "12",
            "--json",
        ])
        .unwrap();
        assert!(matches!(
            cli.command,
            Some(Commands::Companion {
                action: CompanionAction::Say { ttl: Some(12), .. },
                json: true,
                ..
            })
        ));
        assert!(Cli::try_parse_from([
            "osminiai",
            "companion",
            "say",
            "Ready",
            "--state",
            "unknown",
        ])
        .is_err());
    }

    #[test]
    fn no_subcommand_parses_as_none_and_defaults_to_ui() {
        let cli = Cli::try_parse_from(["osminiai"]).expect("no-arg invocation should parse");
        assert!(cli.command.is_none());
        match resolved_command(cli.command) {
            Commands::Ui {
                port,
                bind,
                no_open,
                browser,
                no_mini,
                no_update_check,
            } => {
                assert_eq!(port, 7777);
                assert_eq!(bind, "127.0.0.1");
                assert!(!no_open);
                assert!(!browser);
                assert!(!no_mini);
                assert!(!no_update_check);
            }
            other => panic!("expected ui default, got {other:?}"),
        }
    }

    #[test]
    fn help_and_version_exit_without_a_subcommand() {
        for flag in ["--help", "-h"] {
            let err = Cli::try_parse_from(["osminiai", flag]).unwrap_err();
            assert_eq!(err.kind(), ErrorKind::DisplayHelp, "{flag}");
        }
        for flag in ["--version", "-V"] {
            let err = Cli::try_parse_from(["osminiai", flag]).unwrap_err();
            assert_eq!(err.kind(), ErrorKind::DisplayVersion, "{flag}");
        }
    }

    #[test]
    fn explicit_ui_and_other_subcommands_still_parse() {
        let ui = Cli::try_parse_from(["osminiai", "ui", "--no-open", "--port", "7777"]).unwrap();
        match ui.command {
            Some(Commands::Ui {
                port,
                bind,
                no_open,
                browser,
                no_mini,
                no_update_check,
            }) => {
                assert_eq!(port, 7777);
                assert_eq!(bind, "127.0.0.1");
                assert!(no_open);
                assert!(!browser);
                assert!(!no_mini);
                assert!(!no_update_check);
            }
            other => panic!("expected ui, got {other:?}"),
        }

        let demo = Cli::try_parse_from(["osminiai", "demo"]).unwrap();
        assert!(matches!(demo.command, Some(Commands::Demo { .. })));

        let serve = Cli::try_parse_from(["osminiai", "serve"]).unwrap();
        assert!(matches!(serve.command, Some(Commands::Serve { .. })));

        let mcp = Cli::try_parse_from(["osminiai", "mcp"]).unwrap();
        assert!(matches!(mcp.command, Some(Commands::Mcp)));
    }

    #[test]
    fn no_mini_flag_parses_on_ui_and_root() {
        let ui = Cli::try_parse_from(["osminiai", "ui", "--no-mini", "--no-open"]).unwrap();
        match ui.command {
            Some(Commands::Ui { no_mini, .. }) => assert!(no_mini),
            other => panic!("expected ui, got {other:?}"),
        }
        let root = Cli::try_parse_from(["osminiai", "--no-mini"]).unwrap();
        assert!(root.no_mini);
        let alias = Cli::try_parse_from(["osminiai", "ui", "--no-companion"]).unwrap();
        match alias.command {
            Some(Commands::Ui { no_mini, .. }) => assert!(no_mini),
            other => panic!("expected ui, got {other:?}"),
        }
        assert!(!osminiai::companion::should_launch_desktop(true));
    }

    #[test]
    fn adapter_run_ai_fast_and_profile_flags_parse() {
        let cli = Cli::try_parse_from([
            "osminiai",
            "adapters",
            "run",
            "headless_browser_screenshot",
            "--url",
            "https://example.com",
            "--ai-fast",
            "--fresh-profile",
            "--block-media",
            "--block-urls",
            "*://example.com/editor.js",
            "--wait-stable",
            "--timings",
            "--swiftshader",
        ])
        .unwrap();
        match cli.command {
            Some(Commands::Adapters { action }) => match *action {
                AdapterCmd::Run {
                    ai_fast,
                    fresh_profile,
                    block_media,
                    block_urls,
                    wait_stable,
                    timings,
                    swiftshader,
                    ..
                } => {
                    assert!(ai_fast);
                    assert!(fresh_profile);
                    assert!(block_media);
                    assert_eq!(block_urls, vec!["*://example.com/editor.js".to_string()]);
                    assert!(wait_stable);
                    assert!(timings);
                    assert!(swiftshader);
                }
                other => panic!("expected adapters run, got {other:?}"),
            },
            other => panic!("expected adapters, got {other:?}"),
        }
    }

    #[test]
    fn adapter_run_auto_tab_and_daemon_flags_parse() {
        let cli = Cli::try_parse_from([
            "osminiai",
            "adapters",
            "run",
            "headless_browser_interact",
            "--console-log",
            "--network-log",
            "--max-ms",
            "800",
            "--chrome-args",
            "--mute-audio",
            "--chrome-args=--lang=en",
            "--uncapped-fps",
            "--autoplay",
            "--tab",
            "scene",
            "--reuse-tab",
            "--force-reload",
            "--no-auto",
            "--daemon",
            "--steps",
            "[{\"action\":\"navigate\",\"url\":\"https://example.com\"}]",
        ])
        .unwrap();
        match cli.command {
            Some(Commands::Adapters { action }) => match *action {
                AdapterCmd::Run {
                    console_log,
                    network_log,
                    max_ms,
                    chrome_args,
                    uncapped_fps,
                    autoplay,
                    tab,
                    reuse_tab,
                    force_reload,
                    no_auto,
                    daemon,
                    ..
                } => {
                    assert!(console_log && uncapped_fps && autoplay);
                    assert_eq!(network_log.as_deref(), Some("true"));
                    assert_eq!(max_ms, Some(800));
                    assert_eq!(chrome_args, ["--mute-audio", "--lang=en"]);
                    assert_eq!(tab.as_deref(), Some("scene"));
                    assert!(reuse_tab);
                    assert!(force_reload);
                    assert!(no_auto);
                    assert!(daemon);
                }
                other => panic!("expected adapters run, got {other:?}"),
            },
            other => panic!("expected adapters, got {other:?}"),
        }
    }

    #[test]
    fn qa_flags_parse() {
        let cli = Cli::try_parse_from([
            "osminiai",
            "adapters",
            "run",
            "headless_browser_interact",
            "--storage-in",
            "start.json",
            "--storage-out",
            "end.json",
            "--hook-js",
            "hook.js",
            "--track-events",
            "load,click",
            "--preset",
            "fast-webgl",
            "--url-param",
            "skip=1",
            "--override",
            "*chunk.js=chunk.js",
            "--screenshot",
            "shot.png",
        ])
        .unwrap();
        let Some(Commands::Adapters { action }) = cli.command else {
            panic!()
        };
        let AdapterCmd::Run {
            preset,
            track_events,
            init_script,
            storage_out,
            ..
        } = *action
        else {
            panic!()
        };
        assert_eq!(preset.as_deref(), Some("fast-webgl"));
        assert_eq!(track_events, ["load", "click"]);
        assert_eq!(init_script.as_deref(), Some("hook.js"));
        assert_eq!(storage_out.as_deref(), Some("end.json"));
    }
    #[test]
    fn adapter_run_output_host_overrides_and_timeout_parse() {
        let cli = Cli::try_parse_from([
            "osminiai",
            "adapters",
            "run",
            "headless_browser_screenshot",
            "--url",
            "https://example.com",
            "--timeout-ms",
            "90000",
            "--output-host",
            "shots/home.png",
            "--override-urls",
            "*://example.com/app.js=local/app.js",
            "--route",
            "*://example.com/app.css=mounts/site/app.css",
        ])
        .unwrap();
        match cli.command {
            Some(Commands::Adapters { action }) => match *action {
                AdapterCmd::Run {
                    output_host,
                    override_urls,
                    timeout_ms,
                    ..
                } => {
                    assert_eq!(output_host.as_deref(), Some("shots/home.png"));
                    assert_eq!(timeout_ms, Some(90_000));
                    assert_eq!(
                        override_urls,
                        [
                            "*://example.com/app.js=local/app.js",
                            "*://example.com/app.css=mounts/site/app.css"
                        ]
                    );
                    let rule =
                        osminiai::adapters::cdp::parse_override_spec(&override_urls[1]).unwrap();
                    assert_eq!(rule.pattern, "*://example.com/app.css");
                    assert_eq!(rule.path, "mounts/site/app.css");
                }
                other => panic!("expected adapters run, got {other:?}"),
            },
            other => panic!("expected adapters, got {other:?}"),
        }
    }

    #[test]
    fn update_command_and_no_update_check_flag_parse() {
        let check = Cli::try_parse_from(["osminiai", "update", "--check"]).unwrap();
        match check.command {
            Some(Commands::Update { check, .. }) => assert!(check),
            other => panic!("expected update --check, got {other:?}"),
        }

        let install = Cli::try_parse_from(["osminiai", "update"]).unwrap();
        match install.command {
            Some(Commands::Update { check, force, .. }) => {
                assert!(!check);
                assert!(!force);
            }
            other => panic!("expected update, got {other:?}"),
        }

        let force_install =
            Cli::try_parse_from(["osminiai", "update", "--yes", "--force"]).unwrap();
        match force_install.command {
            Some(Commands::Update {
                yes, check, force, ..
            }) => {
                assert!(yes);
                assert!(!check);
                assert!(force);
            }
            other => panic!("expected update --yes --force, got {other:?}"),
        }
        assert!(Cli::try_parse_from(["osminiai", "update", "--check", "--force"]).is_err());
        assert!(Cli::try_parse_from(["osminiai", "update", "--rollback", "--force"]).is_err());

        let ui = Cli::try_parse_from(["osminiai", "ui", "--no-update-check", "--no-open"]).unwrap();
        match ui.command {
            Some(Commands::Ui {
                no_update_check, ..
            }) => assert!(no_update_check),
            other => panic!("expected ui, got {other:?}"),
        }

        let root = Cli::try_parse_from(["osminiai", "--no-update-check"]).unwrap();
        assert!(root.no_update_check);
        assert!(root.command.is_none());

        let browser = Cli::try_parse_from(["osminiai", "ui", "--browser", "--no-open"]).unwrap();
        match browser.command {
            Some(Commands::Ui {
                browser, no_open, ..
            }) => {
                assert!(browser);
                assert!(no_open);
            }
            other => panic!("expected ui --browser, got {other:?}"),
        }
    }

    #[test]
    fn adapter_run_cpu_renderer_flag_parses() {
        let cli = Cli::try_parse_from([
            "osminiai",
            "adapters",
            "run",
            "headless_browser_screenshot",
            "--url",
            "https://example.com",
            "--cpu-renderer",
            "vrooom",
        ])
        .unwrap();
        match cli.command {
            Some(Commands::Adapters { action }) => match *action {
                AdapterCmd::Run { cpu_renderer, .. } => {
                    assert_eq!(cpu_renderer.as_deref(), Some("vrooom"))
                }
                other => panic!("expected adapters run, got {other:?}"),
            },
            other => panic!("expected adapters, got {other:?}"),
        }
    }

    #[test]
    fn cpu_renderer_flag_value_is_validated_before_running() {
        // The value is validated in the run handler, not by clap, so keep the
        // parser contract exercised through the shared parse function.
        assert!(osminiai::adapters::vrooom::parse_cpu_renderer("vrooom").is_ok());
        let err = osminiai::adapters::vrooom::parse_cpu_renderer("software").unwrap_err();
        assert!(err.to_string().contains("swiftshader, vrooom, auto"));
    }

    #[test]
    fn doctor_command_parses_with_and_without_json() {
        let human = Cli::try_parse_from(["osminiai", "doctor"]).unwrap();
        match human.command {
            Some(Commands::Doctor { json }) => assert!(!json),
            other => panic!("expected doctor, got {other:?}"),
        }
        let json = Cli::try_parse_from(["osminiai", "doctor", "--json"]).unwrap();
        match json.command {
            Some(Commands::Doctor { json }) => assert!(json),
            other => panic!("expected doctor --json, got {other:?}"),
        }
    }
}
