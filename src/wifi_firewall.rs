//! Best-effort diagnostics only. Never change network or firewall settings.

#[cfg(any(windows, test))]
const WARNING: &str = "Windows marks your Wi-Fi as Public, but the firewall allows Mini on Private networks only. On trusted Wi-Fi, go to Settings → Network & internet → Wi-Fi → your network → Private network, or allow TCP port 7429 for OSminiAI-Desktop on the Public profile. Built-in Tailscale works regardless.";

#[cfg(any(target_os = "linux", test))]
const LINUX_UFW_WARNING: &str = "Linux firewall (UFW) is active and does not appear to allow TCP port 7429. To connect from other devices on your network, allow TCP port 7429 (for example: sudo ufw allow 7429/tcp), or use built-in Tailscale which works regardless.";

#[cfg(any(target_os = "linux", test))]
const LINUX_FIREWALLD_WARNING: &str = "Linux firewall (firewalld) is active and does not appear to allow TCP port 7429. To connect from other devices on your network, allow TCP port 7429 (for example: sudo firewall-cmd --add-port=7429/tcp --permanent && sudo firewall-cmd --reload), or use built-in Tailscale which works regardless.";

#[cfg(any(windows, test))]
#[derive(serde::Deserialize)]
struct Snapshot {
    // Interface type, network category, IPv4 and IPv6 connectivity.
    networks: Vec<(u32, String, String, String)>,
    // Profile, protocol, local ports and executable for enabled inbound allows.
    rules: Vec<(String, String, Vec<String>, String)>,
}

#[cfg(any(windows, test))]
fn warning(output: Option<&[u8]>) -> Option<&'static str> {
    let snapshot: Snapshot = serde_json::from_slice(output?).ok()?;
    // IANA ifType 71 identifies Wi-Fi even when the adapter was renamed.
    if !snapshot.networks.iter().any(|(kind, category, v4, v6)| {
        *kind == 71 && category == "Public" && (v4 != "Disconnected" || v6 != "Disconnected")
    }) {
        return None;
    }
    let mut private = false;
    for (profiles, protocol, ports, program) in snapshot.rules {
        let app = program.rsplit(['/', '\\']).next().unwrap_or_default();
        if !matches!(protocol.as_str(), "TCP" | "6" | "Any" | "256")
            || !(app.eq_ignore_ascii_case("osminiai-desktop.exe")
                || app.eq_ignore_ascii_case("osminiai.exe")
                || program == "Any")
        {
            continue;
        }
        let explicit = ports.iter().any(|port| {
            port == "7429" || port.split_once('-').is_some_and(|(lo, hi)| {
                matches!((lo.parse::<u16>(), hi.parse::<u16>()), (Ok(a), Ok(b)) if a <= 7429 && b >= 7429)
            })
        });
        if !explicit && !ports.iter().any(|port| port == "Any") {
            continue;
        }
        for profile in profiles.split(',').map(str::trim) {
            match profile {
                "Any" | "Public" => return None,
                "Private" if explicit || program != "Any" => private = true,
                _ => {}
            }
        }
    }
    private.then_some(WARNING)
}

#[cfg(any(target_os = "linux", test))]
fn port_spec_matches(spec: &str, port: u16) -> bool {
    let trimmed = spec.trim();
    if trimmed.eq_ignore_ascii_case("any") {
        return true;
    }
    for part in trimmed.split(',') {
        let part = part.trim();
        if let Ok(single) = part.parse::<u16>() {
            if single == port {
                return true;
            }
        } else if let Some((lo, hi)) = part.split_once(':').or_else(|| part.split_once('-')) {
            if let (Ok(a), Ok(b)) = (lo.trim().parse::<u16>(), hi.trim().parse::<u16>()) {
                if a <= port && port <= b {
                    return true;
                }
            }
        }
    }
    false
}

#[cfg(any(target_os = "linux", test))]
fn ufw_conf_enabled(ufw_conf: &str) -> bool {
    ufw_conf.lines().any(|line| {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            return false;
        }
        line.split_once('=').is_some_and(|(k, v)| {
            k.trim().eq_ignore_ascii_case("ENABLED") && v.trim().eq_ignore_ascii_case("yes")
        })
    })
}

#[cfg(any(target_os = "linux", test))]
fn ufw_rules_allow_tcp(rules: &str, port: u16) -> bool {
    for raw in rules.lines() {
        let line = raw.trim();
        // Format: ### tuple ### allow tcp 7429 0.0.0.0/0 any 0.0.0.0/0 in
        if let Some(rest) = line.strip_prefix("### tuple ###") {
            let parts: Vec<&str> = rest.split_whitespace().collect();
            if parts.len() >= 4 {
                let action = parts[0];
                let proto = parts[1];
                let dport = parts[2];
                let dir = parts.last().copied().unwrap_or("in");
                if (action.eq_ignore_ascii_case("allow") || action.eq_ignore_ascii_case("limit"))
                    && (proto.eq_ignore_ascii_case("tcp") || proto.eq_ignore_ascii_case("any"))
                    && !dir.eq_ignore_ascii_case("out")
                    && port_spec_matches(dport, port)
                {
                    return true;
                }
            }
            continue;
        }
        // Format: -A ufw-user-input -p tcp --dport 7429 -j ACCEPT
        if line.starts_with("-A ufw-user-input ") || line.starts_with("-A ufw6-user-input ") {
            let tokens: Vec<&str> = line.split_whitespace().collect();
            let mut proto_ok = true;
            let mut port_ok = false;
            let mut target_allow = false;
            let mut i = 0;
            while i < tokens.len() {
                match tokens[i] {
                    "-p" | "--protocol" => {
                        if let Some(p) = tokens.get(i + 1) {
                            proto_ok = p.eq_ignore_ascii_case("tcp")
                                || p.eq_ignore_ascii_case("all");
                        }
                        i += 2;
                    }
                    "--dport" | "--dports" => {
                        if let Some(spec) = tokens.get(i + 1) {
                            if port_spec_matches(spec, port) {
                                port_ok = true;
                            }
                        }
                        i += 2;
                    }
                    "-j" => {
                        if let Some(target) = tokens.get(i + 1) {
                            target_allow = target.eq_ignore_ascii_case("ACCEPT")
                                || target.eq_ignore_ascii_case("ufw-user-limit-accept");
                        }
                        i += 2;
                    }
                    _ => i += 1,
                }
            }
            if proto_ok && port_ok && target_allow {
                return true;
            }
        }
    }
    false
}

#[cfg(any(target_os = "linux", test))]
fn ufw_status_allows_tcp(status: &str, port: u16) -> bool {
    for raw in status.lines() {
        let line = raw.trim();
        if line.is_empty()
            || line.starts_with("Status:")
            || line.starts_with("To ")
            || line.starts_with("--")
        {
            continue;
        }
        let upper = line.to_ascii_uppercase();
        let allows = upper.contains("ALLOW") || upper.contains("LIMIT");
        if !allows
            || upper.contains("ALLOW OUT")
            || upper.contains("LIMIT OUT")
            || upper.contains("DENY")
            || upper.contains("REJECT")
        {
            continue;
        }
        let Some(to_token) = line.split_whitespace().next() else {
            continue;
        };
        let (port_part, proto_ok) = match to_token.split_once('/') {
            Some((p, proto)) => (p, proto.eq_ignore_ascii_case("tcp")),
            None => (to_token, true),
        };
        if proto_ok && port_spec_matches(port_part, port) {
            return true;
        }
    }
    false
}

#[cfg(any(target_os = "linux", test))]
fn linux_ufw_warning(
    port: u16,
    ufw_conf: Option<&str>,
    rules: Option<&str>,
    ufw_status: Option<&str>,
) -> Option<&'static str> {
    let status_active = ufw_status.is_some_and(|s| {
        s.lines().any(|l| {
            let l = l.trim().to_ascii_lowercase();
            l == "status: active" || l.starts_with("status: active ")
        })
    });
    let status_inactive = ufw_status.is_some_and(|s| {
        s.lines().any(|l| {
            let l = l.trim().to_ascii_lowercase();
            l == "status: inactive" || l.starts_with("status: inactive ")
        })
    });
    if status_inactive {
        return None;
    }
    let active = status_active || ufw_conf.is_some_and(ufw_conf_enabled);
    if !active {
        return None;
    }
    if rules.is_some_and(|r| ufw_rules_allow_tcp(r, port))
        || ufw_status.is_some_and(|s| ufw_status_allows_tcp(s, port))
    {
        return None;
    }
    Some(LINUX_UFW_WARNING)
}

#[cfg(any(target_os = "linux", test))]
fn linux_firewalld_warning(
    port: u16,
    state: Option<&str>,
    ports: Option<&str>,
    services: Option<&str>,
) -> Option<&'static str> {
    let running = state.is_some_and(|s| s.trim().eq_ignore_ascii_case("running"));
    if !running {
        return None;
    }
    if let Some(ports_text) = ports {
        for token in ports_text.split_whitespace() {
            if let Some((spec, proto)) = token.split_once('/') {
                if proto.eq_ignore_ascii_case("tcp") && port_spec_matches(spec, port) {
                    return None;
                }
            }
        }
    }
    if let Some(services_text) = services {
        if services_text
            .split_whitespace()
            .any(|svc| svc.eq_ignore_ascii_case("osminiai"))
        {
            return None;
        }
    }
    Some(LINUX_FIREWALLD_WARNING)
}

#[cfg(not(any(windows, target_os = "linux")))]
pub(crate) async fn check(_port: u16) -> Option<&'static str> {
    None
}

#[cfg(target_os = "linux")]
pub(crate) async fn check(port: u16) -> Option<&'static str> {
    use std::process::Stdio;
    use std::time::{Duration, Instant};
    use tokio::sync::Mutex;

    if port != 7429 {
        return None;
    }
    static CACHE: Mutex<Option<(Instant, Option<&'static str>)>> = Mutex::const_new(None);
    let mut cache = CACHE.lock().await;
    if let Some((at, result)) = *cache {
        if at.elapsed() < Duration::from_secs(30) {
            return result;
        }
    }

    async fn run_readonly(program: &str, args: &[&str]) -> Option<String> {
        let mut cmd = tokio::process::Command::new(program);
        cmd.args(args)
            .stdin(Stdio::null())
            .kill_on_drop(true);
        let out = tokio::time::timeout(Duration::from_secs(4), cmd.output())
            .await
            .ok()?
            .ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
    }

    let mut result = None;

    // Best-effort read-only UFW check (never invokes sudo).
    let ufw_conf = std::fs::read_to_string("/etc/ufw/ufw.conf").ok();
    if ufw_conf.as_deref().is_some_and(ufw_conf_enabled) {
        let mut combined_rules = String::new();
        let mut any_rules = false;
        for path in ["/etc/ufw/user.rules", "/etc/ufw/user6.rules"] {
            if let Ok(text) = std::fs::read_to_string(path) {
                any_rules = true;
                combined_rules.push_str(&text);
                combined_rules.push('\n');
            }
        }
        let rules = any_rules.then_some(combined_rules);
        let ufw_status = if rules.is_none() {
            run_readonly("ufw", &["status"]).await
        } else {
            None
        };
        result = linux_ufw_warning(
            port,
            ufw_conf.as_deref(),
            rules.as_deref(),
            ufw_status.as_deref(),
        );
    }

    // Best-effort read-only firewalld check (never invokes sudo).
    if result.is_none() {
        let state = run_readonly("firewall-cmd", &["--state"]).await;
        if state
            .as_deref()
            .is_some_and(|s| s.trim().eq_ignore_ascii_case("running"))
        {
            let ports = run_readonly("firewall-cmd", &["--list-ports"]).await;
            let services = run_readonly("firewall-cmd", &["--list-services"]).await;
            result = linux_firewalld_warning(
                port,
                state.as_deref(),
                ports.as_deref(),
                services.as_deref(),
            );
        }
    }

    *cache = Some((Instant::now(), result));
    result
}

#[cfg(windows)]
pub(crate) async fn check(port: u16) -> Option<&'static str> {
    use std::time::{Duration, Instant};
    use tokio::sync::Mutex;
    use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

    if port != 7429 {
        return None;
    }
    // Coalesce dashboard refreshes, including when the cmdlets are unavailable.
    static CACHE: Mutex<Option<(Instant, Option<&'static str>)>> = Mutex::const_new(None);
    let mut cache = CACHE.lock().await;
    if let Some((at, result)) = *cache {
        if at.elapsed() < Duration::from_secs(30) {
            return result;
        }
    }
    let mut command = tokio::process::Command::new("powershell.exe");
    command
        .creation_flags(CREATE_NO_WINDOW)
        .kill_on_drop(true)
        .args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            include_str!("wifi_firewall.ps1"),
        ]);
    let output = tokio::time::timeout(Duration::from_secs(8), command.output())
        .await
        .ok()
        .and_then(Result::ok)
        .filter(|out| out.status.success());
    let result = warning(output.as_ref().map(|out| out.stdout.as_slice()));
    *cache = Some((Instant::now(), result));
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn detect(
        kind: u32,
        category: &str,
        connectivity: &str,
        rules: serde_json::Value,
    ) -> Option<&'static str> {
        let input = json!({"networks":[[kind,category,connectivity,"Disconnected"]],"rules":rules});
        warning(Some(input.to_string().as_bytes()))
    }

    #[test]
    fn only_connected_public_wifi_warns() {
        let rules = json!([["Private", "TCP", ["7429"], "Any"]]);
        for (kind, category, state, expected) in [
            (71, "Public", "LocalNetwork", true),
            (71, "Public", "Internet", true),
            (71, "Private", "Internet", false),
            (71, "DomainAuthenticated", "Internet", false),
            (6, "Public", "Internet", false),
            (71, "Public", "Disconnected", false),
        ] {
            assert_eq!(
                detect(kind, category, state, rules.clone()).is_some(),
                expected
            );
        }
    }

    #[test]
    fn public_access_overrides_private_rules() {
        for profile in ["Any", "Public", "Private, Public", "Domain, Public"] {
            let rules = json!([
                ["Private", "6", ["7429"], "Any"],
                [profile, "Any", ["7400-7500"], "Any"]
            ]);
            assert_eq!(detect(71, "Public", "Internet", rules), None);
        }
    }

    #[test]
    fn desktop_app_and_ipv6_only_wifi() {
        let input = json!({"networks":[[6,"Private","Internet","Disconnected"],[71,"Public","Disconnected","Internet"]],
            "rules":[["Private","Any",["Any"],r"%ProgramFiles%\OSminiAI-Desktop.exe"],
            ["Public","UDP",["7429"],"Any"],["Public","TCP",["7429"],"other.exe"],["Public","TCP",["7430"],"Any"]]});
        let message = warning(Some(input.to_string().as_bytes())).unwrap();
        for phrase in [
            "Settings → Network & internet",
            "Private network",
            "7429",
            "Tailscale",
        ] {
            assert!(message.contains(phrase));
        }
        let report = json!({"wifi_firewall_warning":message});
        assert!(crate::doctor::human_report(&report).contains(message));
    }

    #[test]
    fn no_evidence_or_failed_probe_is_silent() {
        for rules in [
            json!([]),
            json!([["Private", "UDP", ["7429"], "Any"]]),
            json!([["Private", "TCP", ["7428"], "Any"]]),
            json!([["Private", "TCP", ["Any"], "other.exe"]]),
        ] {
            assert_eq!(detect(71, "Public", "Internet", rules), None);
        }
        assert_eq!(warning(None), None);
        assert_eq!(warning(Some(b"bad output")), None);
        assert_eq!(warning(Some(b"{}")), None);
    }

    #[cfg(not(any(windows, target_os = "linux")))]
    #[tokio::test]
    async fn skips_non_windows() {
        assert_eq!(check(7429).await, None);
    }

    #[test]
    fn linux_ufw_parsing_detects_active_firewall_and_allow_rules() {
        // Disabled or missing UFW stays silent.
        assert_eq!(linux_ufw_warning(7429, None, None, None), None);
        assert_eq!(
            linux_ufw_warning(7429, Some("ENABLED=no\n"), None, None),
            None
        );
        assert_eq!(
            linux_ufw_warning(7429, Some("ENABLED=yes\n"), None, Some("Status: inactive\n")),
            None
        );

        // Active UFW without port 7429 rule warns with plain-language guidance.
        let rules_other = "\
### tuple ### allow tcp 22 0.0.0.0/0 any 0.0.0.0/0 in
-A ufw-user-input -p tcp --dport 22 -j ACCEPT
### tuple ### allow udp 7429 0.0.0.0/0 any 0.0.0.0/0 in
-A ufw-user-input -p udp --dport 7429 -j ACCEPT
### tuple ### deny tcp 7429 0.0.0.0/0 any 0.0.0.0/0 in
-A ufw-user-input -p tcp --dport 7429 -j DROP
";
        let msg = linux_ufw_warning(7429, Some("ENABLED=yes\n"), Some(rules_other), None).unwrap();
        assert!(msg.contains("7429"));
        assert!(msg.contains("Tailscale"));
        let report = json!({"wifi_firewall_warning": msg});
        assert!(crate::doctor::human_report(&report).contains(msg));

        // Active UFW with unreadable rules (non-root) still warns.
        assert!(linux_ufw_warning(7429, Some("ENABLED=yes\n"), None, None).is_some());

        // Active UFW with user.rules allowing 7429/tcp or range stays silent.
        let rules_allow = "### tuple ### allow tcp 7429 0.0.0.0/0 any 0.0.0.0/0 in\n";
        assert_eq!(
            linux_ufw_warning(7429, Some("ENABLED=yes\n"), Some(rules_allow), None),
            None
        );
        let rules_range = "-A ufw-user-input -p tcp -m multiport --dports 7400:7500 -j ACCEPT\n";
        assert_eq!(
            linux_ufw_warning(7429, Some("ENABLED=yes\n"), Some(rules_range), None),
            None
        );

        // Active UFW with `ufw status` output.
        let status_allow = "\
Status: active

To                         Action      From
--                         ------      ----
22/tcp                     ALLOW       Anywhere
7429/tcp                   ALLOW       Anywhere
";
        assert_eq!(
            linux_ufw_warning(7429, Some("ENABLED=yes\n"), None, Some(status_allow)),
            None
        );
        let status_out_only = "\
Status: active

To                         Action      From
--                         ------      ----
7429/tcp                   ALLOW OUT   Anywhere
7429/udp                   ALLOW       Anywhere
";
        assert!(linux_ufw_warning(7429, Some("ENABLED=yes\n"), None, Some(status_out_only)).is_some());
    }

    #[test]
    fn linux_firewalld_parsing_detects_running_firewall_and_allow_rules() {
        assert_eq!(linux_firewalld_warning(7429, None, None, None), None);
        assert_eq!(
            linux_firewalld_warning(7429, Some("not running\n"), None, None),
            None
        );

        // Running without 7429/tcp warns.
        let msg = linux_firewalld_warning(
            7429,
            Some("running\n"),
            Some("80/tcp 7429/udp\n"),
            Some("ssh dhcpv6-client\n"),
        )
        .unwrap();
        assert!(msg.contains("7429"));
        assert!(msg.contains("Tailscale"));

        // Running with exact port, range, or service stays silent.
        assert_eq!(
            linux_firewalld_warning(7429, Some("running"), Some("80/tcp 7429/tcp"), Some("ssh")),
            None
        );
        assert_eq!(
            linux_firewalld_warning(7429, Some("running"), Some("7400-7500/tcp"), None),
            None
        );
        assert_eq!(
            linux_firewalld_warning(7429, Some("running"), Some(""), Some("ssh osminiai")),
            None
        );
    }
}
