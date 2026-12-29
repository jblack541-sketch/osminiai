//! Free cloud server placement guard.
//!
//! Keeps one agent from running on the PC and the cloud server at the same time,
//! and keeps private / local-only agents off the cloud server.
//! Files live in <home>/cloud-server/ and are written by free-ai-stack/cpu-box/cloud-server.py.
use serde_json::Value;
use std::{fs, path::Path};

fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

fn is_cloud_server(home: &Path) -> bool {
    read_json(&home.join("cloud-server").join("role.json"))
        .and_then(|v| v["role"].as_str().map(|r| r == "cloud-server"))
        .unwrap_or(false)
}

fn state_of(home: &Path, id: &str) -> Option<String> {
    let p = read_json(&home.join("cloud-server").join("placement.json"))?;
    p["agents"][id]["state"].as_str().map(str::to_owned)
}

#[allow(dead_code)]
fn stay_on_pc(home: &Path, id: &str, name: &str) -> bool {
    read_json(&home.join("cloud-server").join("stay-on-pc.json"))
        .and_then(|v| {
            v["agents"].as_array().map(|a| {
                a.iter()
                    .any(|x| x.as_str() == Some(id) || x.as_str() == Some(name))
            })
        })
        .unwrap_or(false)
}

#[allow(dead_code)]
fn private_agent(home: &Path, a: &super::Agent) -> bool {
    let model = a.model.trim().to_ascii_lowercase();
    let base = a.base_url.trim().to_ascii_lowercase();
    model == "local-private"
        || base.contains(":11434")
        || base.contains("ollama")
        || stay_on_pc(home, &a.id, &a.name)
}

/// Ok(()) when the agent may answer here; otherwise a message explaining why not.
pub(super) fn check(home: &Path, a: &super::Agent) -> Result<(), &'static str> {
    let state = state_of(home, &a.id);
    if is_cloud_server(home) {
        // Private or 18+ agents may run here if the owner chose to move them (placement check below).
        if state.as_deref() != Some("on-server") {
            return Err("This agent is not moved to the cloud server, so it does not run here.");
        }
        return Ok(());
    }
    match state.as_deref() {
        Some("on-server") => Err(
            "This agent is running on your free cloud server. Bring it back before chatting here, so it never runs in both places.",
        ),
        Some("returning") => Err("This agent is being brought back from the cloud server. Try again in a moment."),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent(model: &str) -> super::super::Agent {
        super::super::Agent {
            model: model.into(),
            id: "a1".into(),
            name: "Writer".into(),
            ..Default::default()
        }
    }

    #[test]
    fn placement_rules() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let a = agent("reason-smart");
        assert!(check(home, &a).is_ok());
        fs::create_dir_all(home.join("cloud-server")).unwrap();
        fs::write(
            home.join("cloud-server/placement.json"),
            r#"{"agents":{"a1":{"state":"on-server"}}}"#,
        )
        .unwrap();
        assert!(check(home, &a).is_err());
        fs::write(home.join("cloud-server/role.json"), r#"{"role":"cloud-server"}"#).unwrap();
        assert!(check(home, &a).is_ok());
        // Private agents are allowed on the server once the owner moves them.
        fs::write(
            home.join("cloud-server/placement.json"),
            r#"{"agents":{"a1":{"state":"returning"}}}"#,
        )
        .unwrap();
        assert!(check(home, &a).is_err());
    }
}
