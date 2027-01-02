use super::*;
use chrono::{DateTime, Utc};
use std::net::{IpAddr, Ipv4Addr};
use tokio::time::timeout;

const SHORT: Duration = Duration::from_secs(3);

fn check(status: &str, message: impl Into<String>) -> Value {
    json!({"status":status,"message":message.into()})
}

fn hostname(url: &reqwest::Url) -> &str {
    url.host_str().unwrap_or_default().trim_matches(['[', ']'])
}

fn is_tailnet(host: &str) -> bool {
    host.trim_end_matches('.').ends_with(".ts.net")
        || host
            .parse::<Ipv4Addr>()
            .is_ok_and(crate::companion::remote::is_tailscale)
}

async fn enable_helper(home: &Path) -> &'static str {
    if require_owner().is_err() {
        return "Run doctor --fix outside the agent session.";
    }
    let Ok(url) = dashboard_url(home) else {
        return "Start the OSminiAI dashboard and retry --fix.";
    };
    let Ok(http) = client(&url, None, 3) else {
        return "Check the local dashboard address.";
    };
    let req = http
        .post(format!("{}/api/team/tailnet", url.trim_end_matches('/')))
        .json(&json!({"action":"enable"}));
    match response(req).await {
        Ok(v) if v["enabled"] == true && v["state"] != "error" => {
            "Asked the dashboard to enable the helper. Check sign-in in OSminiAI."
        }
        Ok(_) => "The dashboard could not enable the helper. Check Team settings.",
        Err(_) => "Cannot reach the OSminiAI dashboard. Start it and retry --fix.",
    }
}

async fn tailnet(home: &Path, host: &str, fix: bool) -> Value {
    if !is_tailnet(host) {
        return check("OK", "No Tailscale address detected.");
    }
    let dir = discovery::user_dir()
        .unwrap_or_else(|| home.to_owned())
        .join("tailnet");
    let enabled = dir.join("enabled").exists();
    let status: Value = fs::read(dir.join("status.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    let state = if !enabled {
        "disabled"
    } else if status["updated"]
        .as_u64()
        .is_none_or(|at| crate::companion::discovery::now().abs_diff(at) >= 15)
    {
        "stale"
    } else {
        status["state"].as_str().unwrap_or("stopped")
    };
    let cli = timeout(
        SHORT,
        tokio::process::Command::new("tailscale")
            .args(["status", "--json"])
            .kill_on_drop(true)
            .stdin(std::process::Stdio::null())
            .output(),
    )
    .await;
    let system = match cli {
        Ok(Ok(out)) if out.status.success() => serde_json::from_slice::<Value>(&out.stdout)
            .ok()
            .and_then(|v| v["BackendState"].as_str().map(str::to_owned))
            .unwrap_or_else(|| "unknown".into()),
        Ok(Err(e)) if e.kind() == std::io::ErrorKind::NotFound => "CLI not found".into(),
        Err(_) => "status timed out".into(),
        _ => "daemon not responding or access denied".into(),
    };
    let repair = enabled && matches!(state, "stopped" | "stale" | "error");
    let ok = state == "running" || system == "Running";
    let advice = if repair && fix {
        enable_helper(home).await
    } else if repair {
        "Start the OSminiAI dashboard and run osminiai team doctor --fix."
    } else if !ok {
        "Open Tailscale, check that the service is running and sign in to the hub's network."
    } else {
        ""
    };
    let mut report = check(
        if ok && !repair { "OK" } else { "WARN" },
        format!("Bundled helper: {state}. System Tailscale: {system}. {advice}"),
    );
    report["helper_enabled"] = json!(enabled);
    report["helper_state"] = json!(state);
    report["tailscale"] = json!(system);
    report
}

async fn probe(
    http: reqwest::Client,
    c: &Connection,
    bot: Option<&str>,
    date: &mut Option<DateTime<Utc>>,
) -> std::result::Result<(), Failure> {
    let mut req = http.post(format!("{}/api/team/check", c.origin()));
    if !c.dashboard {
        req = req.bearer_auth(&c.token);
    }
    let body = bot.map_or_else(|| json!({}), |name| json!({"bot":name}));
    let res = req.json(&body).send().await.map_err(Failure::network)?;
    check_response(res, date).await?;
    c.probe_post(&http).await
}

async fn check_response(
    res: reqwest::Response,
    date: &mut Option<DateTime<Utc>>,
) -> std::result::Result<(), Failure> {
    *date = res
        .headers()
        .get(reqwest::header::DATE)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| DateTime::parse_from_rfc2822(s).ok())
        .map(|t| t.with_timezone(&Utc));
    let v = decode_response(res).await?;
    if v["ok"] != true {
        return Err(Failure::permanent(
            "The address did not confirm a Team connection",
        ));
    }
    Ok(())
}

pub(super) async fn run(c: &Connection, fix: bool, machine: bool) -> Result<()> {
    let bot = c.known_bot();
    let proxy = c
        .proxy
        .as_deref()
        .and_then(|s| reqwest::Url::parse(s).ok())
        .filter(|u| u.scheme() == "http" && u.host().is_some());
    let config = c.validate().and_then(|_| {
        if c.proxy.is_some() && proxy.is_none() {
            return Err(E::msg("Set a valid HTTP proxy URL"));
        }
        if (env::var_os("OSMINIAI_BOT").is_some() || c.bot.is_some()) && bot.is_none() {
            return Err(E::msg("Set a valid bot name"));
        }
        client(&c.url, c.proxy.as_deref(), 5)
    });
    let mut checks = json!({});
    let mut code = 1;
    let mut sent = 0;
    let mut date = None;
    match config {
        Err(e) => {
            checks["config"] = check(
                "FAIL",
                format!("{e}. Check your Team address and token or re-join with a fresh invite."),
            );
            for key in ["dns", "proxy", "tailnet", "reachability_and_auth"] {
                checks[key] = check("WARN", "Skipped until configuration is valid.");
            }
        }
        Ok(http) => {
            let url = web(&c.url).unwrap();
            let host = hostname(&url);
            checks["config"] = check(
                "OK",
                format!(
                    "Hub {}. {}. Bot: {}. Proxy: {}.",
                    c.origin(),
                    if c.dashboard {
                        "Local dashboard"
                    } else {
                        "Token present"
                    },
                    bot.as_deref().unwrap_or("not set"),
                    proxy.as_ref().map(hostname).unwrap_or("no Team override")
                ),
            );
            checks["config"]["host"] = json!(c.origin());
            checks["config"]["bot"] = json!(bot);
            checks["config"]["token_present"] = json!(!c.token.trim().is_empty());
            checks["config"]["proxy"] = json!(proxy.as_ref().map(|p| p.origin().ascii_serialization()));
            checks["dns"] = if host.parse::<IpAddr>().is_ok() {
                check("OK", "Using an IP address.")
            } else if timeout(SHORT, tokio::net::lookup_host((host, 0)))
                .await
                .is_ok_and(|result| result.is_ok_and(|mut addrs| addrs.next().is_some()))
            {
                check("OK", "Hub name resolved.")
            } else {
                check(
                    "WARN",
                    "Cannot resolve the hub locally. Check DNS or your VPN.",
                )
            };
            let mut proxy_down = false;
            checks["proxy"] = if let Some(p) = proxy {
                let addr = (hostname(&p), p.port_or_known_default().unwrap_or(80));
                if matches!(
                    timeout(SHORT, tokio::net::TcpStream::connect(addr)).await,
                    Ok(Ok(_))
                ) {
                    check("OK", "Team proxy accepts connections.")
                } else {
                    proxy_down = true;
                    check("WARN","Team proxy is unreachable. Check its address and start the proxy if needed.")
                }
            } else {
                check("OK", "No explicit Team proxy configured.")
            };
            checks["tailnet"] = tailnet(&c.home, host, fix).await;
            match probe(http, c, bot.as_deref(), &mut date).await {
                Ok(()) => {
                    code = 0;
                    checks["reachability_and_auth"] = json!({"status":"OK","kind":"ok","message":"Hub accepted the Team connection."});
                    sent = c.recover().await;
                }
                Err(mut f) => {
                    c.sanitize(&mut f);
                    if proxy_down
                        && f.status == 0
                        && host.trim_end_matches('.') != "localhost"
                        && !host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
                    {
                        f.message = format!("Proxy connect failed: {}", f.message);
                    }
                    c.note(Some(&f));
                    let kind = f.kind();
                    if kind != "unauthorized" {
                        code = EXIT_STUCK;
                    }
                    let advice = match kind {
                        "unauthorized" => "Your Team token was rejected. Re-join with a fresh invite from OSminiAI.",
                        "connection_refused" => "Check that Team is running and listening on the configured port.",
                        "proxy" => "Check the proxy address and whether it is running.",
                        "dns" => "Check the hub name and DNS settings.",
                        "timeout" => "Check your VPN, network and firewall.",
                        "server_error" => "The hub reported a server error. Check its logs and retry.",
                        "tls" => "Check the hub certificate and your clock.",
                        _ => "Check the Team address and network connection.",
                    };
                    checks["reachability_and_auth"] = json!({"status":"FAIL","kind":kind,"message":format!("{advice} ({kind}) {}",f.message)});
                }
            }
        }
    }
    checks["clock"] = match date.map(|at| (Utc::now() - at).num_seconds().unsigned_abs()) {
        Some(diff) if diff > 120 => check(
            "WARN",
            format!("Clock differs by {diff} seconds. Enable automatic time synchronization."),
        ),
        Some(_) => check("OK", "Clock agrees with the hub."),
        None => check("WARN", "No HTTP Date header available to compare clocks."),
    };
    let health = c.snapshot()?;
    if health.stuck && code == 0 {
        code = EXIT_STUCK;
    }
    checks["outbox"] = check(
        if health.stuck {
            "FAIL"
        } else if health.queued_count > 0 {
            "WARN"
        } else {
            "OK"
        },
        format!(
            "{} waiting, oldest {} s, {} consecutive failures, last success {}. Delivered {sent}.",
            health.queued_count,
            health.oldest_queued_age_secs,
            health.consecutive_failures,
            health
                .last_success_at
                .map(|t| t.to_rfc3339())
                .unwrap_or_else(|| "never".into())
        ),
    );
    checks["outbox"]["queued_count"] = json!(health.queued_count);
    checks["outbox"]["oldest_queued_age_secs"] = json!(health.oldest_queued_age_secs);
    checks["outbox"]["consecutive_failures"] = json!(health.consecutive_failures);
    checks["outbox"]["last_success_at"] = json!(health.last_success_at);
    checks["outbox"]["outbox_flushed"] = json!(sent);
    if machine {
        println!(
            "{}",
            json!({"ok":code==0,"checks":checks,"health":health,"outbox_flushed":sent})
        );
    } else {
        for key in [
            "config",
            "dns",
            "proxy",
            "tailnet",
            "reachability_and_auth",
            "clock",
            "outbox",
        ] {
            let row = &checks[key];
            println!(
                "{} {key}: {}",
                row["status"].as_str().unwrap(),
                row["message"].as_str().unwrap()
            );
        }
    }
    if code != 0 {
        std::process::exit(code)
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn doctor_check_response_and_clock() {
        let mut date = None;
        for status in [401, 403, 503, 200] {
            let response = axum::http::Response::builder()
                .status(status)
                .header("date", "Sun, 06 Nov 1994 08:49:37 GMT")
                .body(r#"{"ok":true}"#)
                .unwrap();
            let result = check_response(response.into(), &mut date).await;
            match status {
                200 => result.unwrap(),
                503 => assert_eq!(result.unwrap_err().kind(), "server_error"),
                _ => assert_eq!(result.unwrap_err().kind(), "unauthorized"),
            }
            assert_eq!(date.unwrap().timestamp(), 784111777);
        }
        assert!(is_tailnet("hub.example.ts.net"));
        assert!(!is_tailnet("hub.ts.net.example.org"));
    }
}
