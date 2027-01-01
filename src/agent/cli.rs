use super::context::valid_id;
use super::*;
#[derive(clap::Subcommand, Debug)]
pub enum AgentCmd {
    /// Preview the model for a task without running it.
    Pick {
        #[arg(long)]
        task: String,
        #[arg(long)]
        bot: Option<String>,
        #[arg(long)]
        job_type: Option<String>,
        #[arg(long)]
        model: Option<String>,
    },
    #[command(skip)]
    Bot {
        #[arg(long)]
        task: String,
        #[arg(long)]
        bot: Option<String>,
        #[arg(long)]
        job_type: Option<String>,
        #[arg(long)]
        model: Option<String>,
        post: bool,
        team: bool,
    },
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
    Cancel {
        run_id: String,
    },
    Resume {
        run_id: String,
    },
}
pub async fn handle(k: Kernel, action: AgentCmd, json: bool) -> Result<()> {
    let home = &k.config().home;
    let job = matches!(
        action,
        AgentCmd::Bot { .. } | AgentCmd::Run { .. } | AgentCmd::Resume { .. }
    );
    let value = match action {
        AgentCmd::Pick {
            task,
            bot,
            job_type,
            model,
        } => {
            let p = router::pick(
                &k,
                &RunConfig {
                    goal: task,
                    job_type,
                    model,
                    ..Default::default()
                },
            )
            .await?;
            if bot.is_some() {
                router::record_pick_activity(&k, bot.as_deref(), &p)
            }
            json!(p)
        }
        AgentCmd::Bot {
            task,
            bot,
            job_type,
            model,
            post,
            ..
        } => json!(
            run_agent_job(
                Arc::new(k),
                RunConfig {
                    goal: task,
                    bot,
                    job_type,
                    model,
                    post_to_team: post,
                    ..Default::default()
                }
            )
            .await?
        ),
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
        AgentCmd::Cancel { run_id } => json!(cancel_job(home, &run_id)?),
        AgentCmd::Resume { run_id } => json!(resume_agent_job(Arc::new(k), &run_id).await?),
    };
    print_result(value, json, job)
}

fn print_result(value: Value, json: bool, job: bool) -> Result<()> {
    if json {
        println!("{}", value)
    } else if let Some(line) = value["activity_line"].as_str() {
        println!("{line} ({})", value["model"].as_str().unwrap_or_default())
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
            if let Some(line) = s["last_pick"]["activity_line"].as_str() {
                println!("{line}")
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

async fn response(req: reqwest::RequestBuilder) -> Result<Value> {
    Ok(req.send().await?.error_for_status()?.json().await?)
}

async fn export_remote(client: &reqwest::Client, url: &str, dir: &Path) -> Result<Value> {
    let tree = response(client.get(format!("{url}/v1/vfs/tree"))).await?;
    let invalid =
        || OsMiniError::Invalid("Invalid workspace entry or unsupported file type".into());
    let mut files = vec![];
    for entry in tree["entries"].as_array().ok_or_else(invalid)? {
        if entry["is_dir"] == true {
            continue;
        }
        if entry["is_file"] != true {
            return Err(invalid());
        }
        let path = entry["path"].as_str().ok_or_else(invalid)?;
        let file = response(
            client
                .get(format!("{url}/v1/vfs/file"))
                .query(&[("path", path)]),
        )
        .await?;
        let content = file["content"].as_str().ok_or_else(invalid)?;
        let bytes = match file["encoding"].as_str() {
            Some("hex") => hex::decode(content).map_err(|_| invalid())?,
            Some("utf8") => content.as_bytes().to_vec(),
            _ => return Err(invalid()),
        };
        let (tmp, dest) = stage_output(dir, path, &bytes)?;
        tmp.persist(dest).map_err(|e| e.error)?;
        files.push(path);
    }
    Ok(json!(files))
}

pub async fn forward(url: &str, action: AgentCmd, json: bool) -> Result<()> {
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(30))
        .build()?;
    let api = format!("{url}/api/agent");
    let runs = format!("{api}/runs");
    let job = matches!(
        action,
        AgentCmd::Bot { .. } | AgentCmd::Run { .. } | AgentCmd::Resume { .. }
    );
    let mut output = None;
    let mut value = match action {
        AgentCmd::Pick {
            task,
            bot,
            job_type,
            model,
        } => {
            response(
                client
                    .post(format!("{url}/api/bots/pick"))
                    .json(&json!({"task":task,"bot":bot,"job_type":job_type,"model":model})),
            )
            .await?
        }
        AgentCmd::Bot {
            task,
            bot,
            job_type,
            model,
            post,
            team,
        } => {
            let group = if team { "team" } else { "bots" };
            response(client.post(format!("{url}/api/{group}/run")).json(&json!({"task":task,"bot":bot,"job_type":job_type,"model":model,"post_to_team":post}))).await?
        }
        AgentCmd::Export { dest_dir } => export_remote(&client, url, &dest_dir).await?,
        AgentCmd::Providers => response(client.get(format!("{api}/providers"))).await?,
        AgentCmd::Status { run_id: None } => response(client.get(&runs)).await?,
        AgentCmd::Run {
            goal,
            out_dir,
            allow_paid,
            max_steps,
            max_calls_per_provider,
            cap_provider,
        } => {
            output = out_dir;
            let config = json!({
                "goal":goal,
                "allow_paid":allow_paid,
                "max_steps":max_steps,
                "max_calls_per_provider":max_calls_per_provider,
                "cap_provider":cap_provider,
            });
            response(client.post(format!("{api}/run")).json(&config)).await?
        }
        AgentCmd::Status { run_id: Some(id) } => {
            response(client.get(format!("{runs}/{}", valid_id(&id)?))).await?
        }
        AgentCmd::Cancel { run_id } => {
            response(client.post(format!("{runs}/{}/cancel", valid_id(&run_id)?))).await?
        }
        AgentCmd::Resume { run_id } => {
            response(client.post(format!("{runs}/{}/resume", valid_id(&run_id)?))).await?
        }
    };
    if job {
        let id = valid_id(value["run_id"].as_str().unwrap_or_default())?;
        let endpoint = format!("{runs}/{id}");
        let mut seen = value["state"]["events"].as_array().map_or(0, Vec::len);
        if !json {
            eprintln!("Run {id}")
        }
        loop {
            value = response(client.get(&endpoint)).await?;
            if !json {
                if let Some(events) = value["events"].as_array() {
                    for event in events.iter().skip(seen) {
                        if let Some(msg) = event["message"].as_str() {
                            eprintln!("{msg}")
                        }
                    }
                    seen = events.len();
                }
            }
            if value["status"] != "Running" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(400)).await;
        }
        if value["status"] == "Completed" {
            if let Some(dir) = output {
                export_remote(&client, url, &dir).await?;
            }
        }
    }
    print_result(value, json, job)
}
