use clap::{Parser, Subcommand};
use osminiai::bench::{run_bench, BenchConfig};
use osminiai::config::{default_home, Capabilities, KernelConfig};
use osminiai::demo::{demo_config, run_demo};
use osminiai::kernel::Kernel;
use osminiai::mcp::McpServer;
use osminiai::server::{serve_with, ui_bind, ServeOptions};
use std::path::PathBuf;

#[derive(Parser, Debug)]
#[command(
    name = "osminiai",
    version,
    about = "Lightweight headless OS for AI agents"
)]
struct Cli {
    /// Data directory (default: $OSMINIAI_HOME or ./.osminiai)
    #[arg(long, global = true)]
    home: Option<PathBuf>,

    /// Keep state in memory only
    #[arg(long, global = true)]
    memory_only: bool,

    /// Default session id
    #[arg(long, global = true, default_value = "default")]
    session: String,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand, Debug)]
enum Commands {
    /// Run as a stdio MCP server
    Mcp,
    /// Run the headless daemon with REST/JSON-RPC + MCP HTTP
    Serve {
        #[arg(long, default_value = "127.0.0.1:7420")]
        bind: String,
        /// Open the local dashboard in the default browser
        #[arg(long)]
        open: bool,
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
    /// Run a Wasm module or policy-gated native command
    Run {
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
        action: AdapterCmd,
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
}

#[derive(Subcommand, Debug)]
enum AdapterCmd {
    /// List discovered headless tools on this host
    List,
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
        #[arg(long)]
        output: Option<String>,
        #[arg(long)]
        scene: Option<String>,
        #[arg(long)]
        script: Option<String>,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        snapshot: bool,
        #[arg(long)]
        timeout_ms: Option<u64>,
        #[arg(last = true)]
        extra: Vec<String>,
    },
}

#[derive(Subcommand, Debug)]
enum VfsCmd {
    Read {
        path: String,
    },
    Write {
        path: String,
        content: String,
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

pub async fn run() -> osminiai::Result<()> {
    let cli = Cli::parse();
    let home = cli.home.unwrap_or_else(default_home);
    match cli.command {
        Commands::Mcp => {
            let kernel = boot(&home, cli.memory_only, &cli.session).await?;
            McpServer::new(kernel).serve_stdio().await
        }
        Commands::Serve { bind, open } => {
            let kernel = boot(&home, cli.memory_only, &cli.session).await?;
            serve_with(
                kernel,
                ServeOptions {
                    bind,
                    open_browser: open,
                    fallback_ports: false,
                    dashboard_banner: open,
                },
            )
            .await
        }
        Commands::Ui {
            port,
            bind,
            no_open,
        } => {
            let kernel = boot(&home, cli.memory_only, &cli.session).await?;
            let bind = ui_bind(&bind, port)?;
            serve_with(
                kernel,
                ServeOptions {
                    bind,
                    open_browser: !no_open,
                    fallback_ports: true,
                    dashboard_banner: true,
                },
            )
            .await
        }
        Commands::Vfs { action } => {
            let kernel = boot(&home, cli.memory_only, &cli.session).await?;
            handle_vfs(&kernel, &cli.session, action)
        }
        Commands::Snapshot { action } => {
            let kernel = boot(&home, cli.memory_only, &cli.session).await?;
            handle_snap(&kernel, &cli.session, action)
        }
        Commands::Run {
            wasm,
            wat,
            func,
            fuel,
            timeout_ms,
            cmd,
        } => {
            let kernel = boot(&home, cli.memory_only, &cli.session).await?;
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
                if result.status != 0 {
                    std::process::exit(result.status);
                }
                Ok(())
            } else {
                Err(osminiai::OsMiniError::Invalid(
                    "run requires --wasm/--wat or a command after --".into(),
                ))
            }
        }
        Commands::Adapters { action } => {
            let kernel = boot(&home, cli.memory_only, &cli.session).await?;
            handle_adapters(&kernel, &cli.session, action).await
        }
        Commands::Bench { json, quick } => {
            let work_dir = if home.ends_with(".osminiai") {
                home.join("bench")
            } else {
                home.join("bench")
            };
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

async fn boot(home: &PathBuf, memory_only: bool, session: &str) -> osminiai::Result<Kernel> {
    let mut cfg = KernelConfig::new(home.clone());
    cfg.memory_only = memory_only;
    cfg.default_session = session.to_string();
    let kernel = Kernel::boot(cfg).await?;
    kernel.ensure_session(session, Capabilities::all())?;
    Ok(kernel)
}

fn handle_vfs(kernel: &Kernel, session: &str, action: VfsCmd) -> osminiai::Result<()> {
    match action {
        VfsCmd::Read { path } => {
            let bytes = kernel.vfs_read(session, &path)?;
            print!("{}", String::from_utf8_lossy(&bytes));
        }
        VfsCmd::Write { path, content } => kernel.vfs_write(session, &path, content.as_bytes())?,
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
    kernel: &Kernel,
    session: &str,
    action: AdapterCmd,
) -> osminiai::Result<()> {
    match action {
        AdapterCmd::List => {
            println!("{}", serde_json::to_string_pretty(&kernel.adapters_list())?);
        }
        AdapterCmd::Run {
            tool,
            json,
            url,
            html_path,
            output,
            scene,
            script,
            name,
            snapshot,
            timeout_ms,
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
                if !extra.is_empty() {
                    obj.insert(
                        "args".into(),
                        serde_json::Value::Array(
                            extra.into_iter().map(serde_json::Value::String).collect(),
                        ),
                    );
                }
            }
            let result = kernel.adapter_run(session, &tool, args).await?;
            println!("{}", serde_json::to_string_pretty(&result)?);
        }
    }
    Ok(())
}

fn handle_snap(kernel: &Kernel, session: &str, action: SnapCmd) -> osminiai::Result<()> {
    match action {
        SnapCmd::Create { name } => {
            let meta = kernel.snapshot_create(session, name.as_deref())?;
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
