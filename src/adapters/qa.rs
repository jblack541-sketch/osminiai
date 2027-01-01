use super::{cdp, host_output::HostRoots};
use crate::{
    error::{OsMiniError, Result},
    vfs::Vfs,
};
use serde_json::{json, Value};
use std::time::Duration;

pub fn screenshot_path(args: &Value) -> Option<&str> {
    ["screenshot_path", "out_path", "screenshot"]
        .iter()
        .find_map(|k| args[*k].as_str())
}

pub fn steps(args: &Value) -> Result<Vec<cdp::BrowserStep>> {
    let mut raw = args["steps"].clone();
    if let Some(text) = raw.as_str() {
        raw = serde_json::from_str(text)?;
    }
    if raw.is_null() {
        raw = json!([]);
    }
    let list = raw
        .as_array_mut()
        .ok_or_else(|| OsMiniError::Invalid("expected steps array".into()))?;
    if !list.iter().any(|step| step["action"] == "navigate") {
        if let Some(url) = args["url"].as_str() {
            list.insert(0, json!({"action":"navigate","url":url}));
        } else if let Some(path) = args["html_path"].as_str() {
            list.insert(0, json!({"action":"navigate","html_path":path}));
        }
    }
    if let Some(path) = screenshot_path(args) {
        list.push(json!({"action":"screenshot","screenshot_path":path}));
    }
    for step in list {
        if step["action"] == "press_key" {
            step["action"] = json!("press");
        }
        if step["action"] == "screenshot" {
            if let Some(path) = screenshot_path(step).map(String::from) {
                if let Some(rel) = path.strip_prefix("vfs://") {
                    step["output"] = json!(rel);
                } else {
                    step["output_host"] = json!(path);
                }
            }
        }
        if step["action"] == "navigate" {
            if let Some(param) = args["url_param"]
                .as_str()
                .or(args["state_skip_param"].as_str())
            {
                let (k, v) = param
                    .split_once('=')
                    .ok_or_else(|| OsMiniError::Invalid("expected key=value".into()))?;
                let mut url = reqwest::Url::parse(step["url"].as_str().unwrap_or_default())
                    .map_err(|e| OsMiniError::Invalid(e.to_string()))?;
                url.query_pairs_mut().append_pair(k, v);
                step["url"] = json!(url.as_str());
            }
        }
    }
    serde_json::from_value(raw).map_err(Into::into)
}

fn read(roots: &HostRoots, vfs: &Vfs, path: &str) -> Result<String> {
    if let Some(rel) = path.strip_prefix("vfs://") {
        return String::from_utf8(vfs.read(rel)?).map_err(|e| OsMiniError::Invalid(e.to_string()));
    }
    Ok(std::fs::read_to_string(roots.resolve(path)?)?)
}

pub fn script_path(s: &str) -> bool {
    s.starts_with("vfs://") || std::path::Path::new(s).is_file()
}

pub fn prepare(args: &mut Value, roots: &HostRoots, vfs: &Vfs) -> Result<()> {
    for key in ["init_script", "hook_js"] {
        if let Some(s) = args[key].as_str() {
            if script_path(s) {
                args[key] = json!(read(roots, vfs, s)?);
            }
        }
    }
    Ok(())
}

pub fn restore(
    args: &Value,
    roots: &HostRoots,
    vfs: &Vfs,
    opts: &mut cdp::InteractOptions,
) -> Result<()> {
    if let Some(path) = args["state_in"].as_str() {
        let state: Value = serde_json::from_str(&read(roots, vfs, path)?)?;
        if state["version"] != 1
            || !state["origin"].is_string()
            || state["origin"] == "null"
            || !["localStorage", "sessionStorage"].iter().all(|k| {
                state[*k]
                    .as_object()
                    .is_some_and(|m| m.values().all(Value::is_string))
            })
        {
            return Err(OsMiniError::Invalid(
                "invalid origin-bound storage snapshot".into(),
            ));
        }
        opts.init_scripts.insert(
            0,
            format!(
                "{}(JSON.parse({}))",
                include_str!("cdp/resume.js"),
                json!(state.to_string())
            ),
        );
        opts.force_reload = true;
    }
    Ok(())
}

const SNAPSHOT: &str = "({
    version: 1,
    origin: location.origin,
    localStorage: {...localStorage},
    sessionStorage: {...sessionStorage},
    indexedDB: []
})";

pub async fn export(
    client: &mut cdp::CdpClient,
    roots: &HostRoots,
    vfs: &Vfs,
    path: &str,
) -> Result<Option<String>> {
    let state = tokio::time::timeout(Duration::from_secs(2), client.evaluate(SNAPSHOT))
        .await
        .map_err(|_| OsMiniError::Timeout(2000))??;
    if !state["origin"].is_string() || state["origin"] == "null" {
        return Err(OsMiniError::Invalid(
            "storage export needs a non-opaque origin".into(),
        ));
    }
    let bytes = serde_json::to_vec(&state)?;
    if let Some(rel) = path.strip_prefix("vfs://") {
        vfs.write(rel, &bytes)?;
        return Ok(None);
    }
    let written = roots.write(path, &bytes, Some(vfs))?;
    Ok(Some(written.display().to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn initial_navigation() {
        for field in ["url", "html_path"] {
            let parsed = steps(&json!({(field): "target", "steps":[{"action":"click","selector":"button"}]})).unwrap();
            assert_eq!(parsed[0].action, "navigate");
            assert_eq!(parsed[1].action, "click");
        }
        let explicit = steps(&json!({"url":"hint","steps":[{"action":"navigate","html_path":"file"}]})).unwrap();
        assert_eq!(explicit.len(), 1);
        assert_eq!(explicit[0].html_path.as_deref(), Some("file"));
    }

    #[test]
    fn storage_and_enabled_scripts() {
        let script = r#"
        const assert=require("assert");
        const window={},top=window;
        global.location={origin:"https://example.test"};
        class Storage {
            clear(){for(const k of Object.keys(this))delete this[k]}
            setItem(k,v){this[k]=v}
        }
        const localStorage=window.localStorage=new Storage(), sessionStorage=window.sessionStorage=new Storage();
        localStorage.a="one";sessionStorage.b="two";
        const saved=SNAPSHOT;
        localStorage.clear();sessionStorage.clear();
        const resume=RESUME;
        resume({...saved,origin:"https://other.test"});
        assert(!localStorage.a);
        resume(saved);
        assert.equal(localStorage.a,"one");assert.equal(sessionStorage.b,"two");
        const find=ENABLED;
        const button={innerText:"Start",matches:()=>false,closest:()=>false,getClientRects:()=>[{width:1,height:1}],checkVisibility:()=>true};
        global.document={querySelectorAll:()=>[button]};
        global.getComputedStyle=e=>e;
        assert.equal(find("","Start"),button);
        for(const change of [{disabled:true},{closest:()=>true},{pointerEvents:"none"},{checkVisibility:()=>false},{getClientRects:()=>[]}]){
            document.querySelectorAll=()=>[{...button,...change}];
            assert(!find("","Start"));
        }
        "#.replace("SNAPSHOT",SNAPSHOT).replace("RESUME",include_str!("cdp/resume.js")).replace("ENABLED",include_str!("cdp/enabled.js"));
        match std::process::Command::new("node")
            .args(["-e", &script])
            .status()
        {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => eprintln!("Node unavailable"),
            status => assert!(status.unwrap().success()),
        }
    }
    #[test]
    fn preset_and_wait_budget() {
        let opts = cdp::InteractOptions::from_args(
            &json!({"preset":"fast-webgl","timeout_ms":91000,"track_events":["load"]}),
            30000,
        )
        .unwrap();
        assert!(opts.launch.gpu);
        let flags = crate::adapters::browser::interactive_args(
            std::path::Path::new("profile"),
            opts.launch.clone(),
        );
        for flag in [
            "--enable-webgl",
            "--force-prefers-reduced-motion",
            "--disable-background-timer-throttling",
        ] {
            assert!(flags.iter().any(|s| s == flag));
        }
        assert_eq!(
            opts.wait_until,
            crate::adapters::browser::WaitUntil::DomContentLoaded
        );
        assert_eq!(opts.nav_timeout_ms(), 91000);
        assert_eq!(opts.launch.wait_stable_timeout_ms, 91000);
        assert!(opts
            .init_scripts
            .iter()
            .any(|s| s.contains("__osminiai_qa")));
    }
    #[test]
    fn paths_and_query() {
        let steps = cdp::parse_steps(&json!({"url_param":"a=one two","steps":[
            {"action":"navigate","url":"https://example.test/?x=y#frag"},
            {"action":"screenshot","out_path":"dir/image.png"},
            {"action":"screenshot","screenshot_path":"vfs://dir/image.png"}
        ]}))
        .unwrap();
        assert_eq!(
            steps[0].url.as_deref(),
            Some("https://example.test/?x=y&a=one+two#frag")
        );
        assert_eq!(steps[1].output_host.as_deref(), Some("dir/image.png"));
        assert_eq!(steps[2].output.as_deref(), Some("dir/image.png"));
        assert!(cdp::parse_steps(&json!({"steps":[{"action":"wait_enabled"}]})).is_err());
    }
}
