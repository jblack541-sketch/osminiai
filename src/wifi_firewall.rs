//! Best-effort diagnostics only. Never change network or firewall settings.

#[cfg(any(windows, test))]
const WARNING: &str = "Windows marks your Wi-Fi as Public, but the firewall allows Mini on Private networks only. On trusted Wi-Fi, go to Settings → Network & internet → Wi-Fi → your network → Private network, or allow TCP port 7429 for OSminiAI-Desktop on the Public profile. Built-in Tailscale works regardless.";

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

#[cfg(not(windows))]
pub(crate) async fn check(_port: u16) -> Option<&'static str> {
    None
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

    #[cfg(not(windows))]
    #[tokio::test]
    async fn skips_non_windows() {
        assert_eq!(check(7429).await, None);
    }
}
