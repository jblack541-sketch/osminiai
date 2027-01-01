use super::*;
#[derive(clap::Subcommand, Debug)]
pub enum AgentCmd {
    Run {
        goal: String,
        #[arg(long)]
        out_dir: Option<std::path::PathBuf>,
        #[arg(long)]
        allow_paid: bool,
        #[arg(long, default_value_t = 20)]
        max_steps: u32,
        /// Testing only: force a switch after this many calls to the first provider or --cap-provider.
        #[arg(long)]
        max_calls_per_provider: Option<u32>,
        /// Testing only: limit calls to this provider ID.
        #[arg(long, requires = "max_calls_per_provider")]
        cap_provider: Option<String>,
    },
    Export {
        dest_dir: std::path::PathBuf,
    },
    Providers,
    Status {
        run_id: Option<String>,
    },
    Resume {
        run_id: String,
    },
}
pub async fn handle(k: Kernel, action: AgentCmd, json: bool) -> Result<()> {
    let home = &k.config().home;
    let job = matches!(action, AgentCmd::Run { .. } | AgentCmd::Resume { .. });
    let value = match action {
        AgentCmd::Export { dest_dir } => {
            json!(export_workspace(&k, k.default_session(), &dest_dir)?)
        }
        AgentCmd::Providers => providers::Settings::read(home)?.public().await,
        AgentCmd::Status { run_id: Some(id) } => json!(context::AgentTaskState::load(home, &id)?),
        AgentCmd::Status { run_id: None } => json!(context::AgentTaskState::list(home)?),
        AgentCmd::Run {
            goal,
            out_dir,
            allow_paid,
            max_steps,
            max_calls_per_provider,
            cap_provider,
        } => {
            let k = Arc::new(k);
            let state = run_agent_job(
                k.clone(),
                RunConfig {
                    goal,
                    out_dir: out_dir
                        .as_ref()
                        .map(|p| {
                            std::path::absolute(p)?
                                .into_os_string()
                                .into_string()
                                .map_err(|_| {
                                    OsMiniError::Invalid("Output path must be UTF-8".into())
                                })
                        })
                        .transpose()?,
                    allow_paid,
                    max_steps,
                    max_calls_per_provider,
                    cap_provider,
                    ..Default::default()
                },
            )
            .await?;
            if state.status == context::Status::Completed {
                if let Some(dir) = out_dir {
                    export_workspace(&k, k.default_session(), &dir)?;
                }
            }
            json!(state)
        }
        AgentCmd::Resume { run_id } => json!(resume_agent_job(Arc::new(k), &run_id).await?),
    };
    if json {
        println!("{}", value)
    } else if let Some(ps) = value["providers"].as_array() {
        for p in ps {
            println!(
                "{}  {}  {}",
                p["id"],
                p["model"],
                if p["enabled"] == false {
                    "disabled"
                } else if p["requires_key"] == true && p["has_key"] == false {
                    "needs key"
                } else {
                    "enabled"
                }
            )
        }
    } else {
        for s in value
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or(std::slice::from_ref(&value))
        {
            if let Some(path) = s.as_str() {
                println!("{path}");
                continue;
            }
            println!("{}  {}  {}", s["run_id"], s["status"], s["goal"]);
            for field in ["final_answer", "error"] {
                if let Some(text) = s[field].as_str() {
                    println!("{text}")
                }
            }
        }
    }
    // Returning Err would make main print a second JSON object.
    if job && value["status"] != json!(context::Status::Completed) {
        std::process::exit(1);
    }
    Ok(())
}
