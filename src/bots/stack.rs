use serde_json::{json, Value};
use std::{
    env,
    net::{SocketAddr, TcpStream},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Mutex,
    thread,
    time::{Duration, Instant},
};

#[cfg(windows)]
const SCRIPTS: [&str; 2] = ["router/start-local.ps1", "start-router.bat"];
#[cfg(not(windows))]
const SCRIPTS: [&str; 2] = ["router/start-local.sh", "start-router.sh"];
const VENV: &str = if cfg!(windows) {
    ".venv/Scripts/litellm.exe"
} else {
    ".venv/bin/litellm"
};

fn candidates(
    home: &Path,
    override_dir: Option<PathBuf>,
    exe_dir: Option<PathBuf>,
    fallback: Option<PathBuf>,
) -> impl Iterator<Item = PathBuf> {
    [
        override_dir,
        Some(home.join("free-ai-stack")),
        exe_dir.map(|p| p.join("free-ai-stack")),
        fallback,
    ]
    .into_iter()
    .flatten()
    .filter(|p| !p.as_os_str().is_empty())
}

pub(crate) fn discover_dir(mut dirs: impl Iterator<Item = PathBuf>) -> Option<PathBuf> {
    dirs.find_map(|dir| {
        if !dir.join(".env").is_file()
            || !dir.join(VENV).is_file()
            || !SCRIPTS.iter().any(|s| dir.join(s).is_file())
        {
            return None;
        }
        std::path::absolute(dir).ok()
    })
}

fn discover(dirs: impl Iterator<Item = PathBuf>) -> Option<PathBuf> {
    let root = discover_dir(dirs)?;
    SCRIPTS.iter().map(|s| root.join(s)).find(|s| s.is_file())
}

pub(crate) fn directories(home: &Path) -> impl Iterator<Item = PathBuf> {
    #[cfg(windows)]
    let fallback = Some(PathBuf::from(r"C:\AI\osminiai-free-stack"));
    #[cfg(not(windows))]
    let fallback = env::var_os("HOME").map(|p| PathBuf::from(p).join("osminiai-free-stack"));
    candidates(
        home,
        env::var_os("OSMINIAI_FREE_STACK_DIR").map(Into::into),
        env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_owned)),
        fallback,
    )
}

pub(super) fn launcher(home: &Path) -> Option<PathBuf> {
    discover(directories(home))
}

pub(super) fn saved(dirs: impl Iterator<Item = PathBuf>) -> Option<Value> {
    let dirs: Vec<PathBuf> = dirs.collect();
    let path = discover_dir(dirs.iter().cloned())
        .map(|d| d.join(".env"))
        .or_else(|| dirs.into_iter().map(|d| d.join(".env")).find(|p| p.is_file()))?;
    let text = std::fs::read_to_string(path).ok()?;
    let has = |key: &str| {
        text.trim_start_matches('\u{feff}')
            .lines()
            .rev()
            .find_map(|line| {
                let (name, value) = line.split_once('=')?;
                let name = name.trim();
                let name = name.strip_prefix("export ").unwrap_or(name).trim();
                (name == key).then(|| {
                    let value = value.split('#').next().unwrap_or_default().trim();
                    !value.trim_matches(['\'', '"']).trim().is_empty()
                })
            })
            .unwrap_or(false)
    };
    Some(json!({
        "Gemini": has("GEMINI_API_KEY"), "Groq": has("GROQ_API_KEY"),
        "NVIDIA NIM": has("NVIDIA_NIM_API_KEY"), "OpenRouter": has("OPENROUTER_API_KEY"),
    }))
}

const FORBIDDEN_FREE_CLOUD_TARGETS: &[&str] = &[
    "local-private",
    "ollama",
    "openai/gpt-4",
    "anthropic/",
    "burst-llm",
];

fn has_forbidden_free_cloud_target(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    FORBIDDEN_FREE_CLOUD_TARGETS
        .iter()
        .any(|needle| lower.contains(needle))
}

fn strip_yaml_comment(line: &str) -> &str {
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    for (idx, ch) in line.char_indices() {
        if in_double {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            }
            continue;
        }
        if in_single {
            if ch == '\'' {
                in_single = false;
            }
            continue;
        }
        match ch {
            '\'' => in_single = true,
            '"' => in_double = true,
            '#' => return &line[..idx],
            _ => {}
        }
    }
    line
}

fn unquote_yaml_scalar(raw: &str) -> &str {
    let trimmed = raw.trim();
    if trimmed.len() >= 2
        && ((trimmed.starts_with('"') && trimmed.ends_with('"'))
            || (trimmed.starts_with('\'') && trimmed.ends_with('\'')))
    {
        &trimmed[1..trimmed.len() - 1]
    } else {
        trimmed
    }
}

fn split_yaml_kv(s: &str) -> Option<(&str, &str)> {
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    for (idx, ch) in s.char_indices() {
        if in_double {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            }
            continue;
        }
        if in_single {
            if ch == '\'' {
                in_single = false;
            }
            continue;
        }
        match ch {
            '\'' => in_single = true,
            '"' => in_double = true,
            ':' => {
                let rest = &s[idx + 1..];
                if rest.is_empty() || rest.starts_with([' ', '\t']) {
                    return Some((&s[..idx], rest.trim()));
                }
            }
            _ => {}
        }
    }
    None
}

fn litellm_reasoning_is_clean_free_cloud(yaml: &str) -> bool {
    let mut top_section = String::new();

    let mut in_item = false;
    let mut item_indent: usize = 0;
    let mut item_model_name = String::new();
    let mut item_targets: Vec<String> = Vec::new();

    let mut in_fallbacks = false;
    let mut fallbacks_indent: usize = 0;
    let mut in_reasoning_fallback = false;
    let mut reasoning_fallback_indent: usize = 0;

    let flush_item =
        |in_item: &mut bool, model_name: &mut String, targets: &mut Vec<String>| -> bool {
            let ok = if *in_item && model_name.eq_ignore_ascii_case("reasoning") {
                !targets.iter().any(|t| has_forbidden_free_cloud_target(t))
            } else {
                true
            };
            *in_item = false;
            model_name.clear();
            targets.clear();
            ok
        };

    for raw_line in yaml.trim_start_matches('\u{feff}').lines() {
        let clean = strip_yaml_comment(raw_line).trim_end();
        let trimmed = clean.trim_start();
        if trimmed.is_empty() {
            continue;
        }
        let indent = clean.len() - trimmed.len();

        if indent == 0 && !trimmed.starts_with('-') {
            if !flush_item(&mut in_item, &mut item_model_name, &mut item_targets) {
                return false;
            }
            in_fallbacks = false;
            in_reasoning_fallback = false;
            if let Some((key, rest)) = split_yaml_kv(trimmed) {
                top_section = unquote_yaml_scalar(key).to_ascii_lowercase();
                if top_section.ends_with("fallbacks") {
                    if rest.to_ascii_lowercase().contains("reasoning")
                        && has_forbidden_free_cloud_target(rest)
                    {
                        return false;
                    }
                    in_fallbacks = true;
                    fallbacks_indent = 0;
                }
            }
            continue;
        }

        if top_section == "model_list" {
            let starts_item = trimmed == "-" || trimmed.starts_with("- ");
            if starts_item && (!in_item || indent <= item_indent) {
                if !flush_item(&mut in_item, &mut item_model_name, &mut item_targets) {
                    return false;
                }
                in_item = true;
                item_indent = indent;
                let after_dash = trimmed.strip_prefix('-').unwrap_or("").trim();
                if let Some((k, v)) = split_yaml_kv(after_dash) {
                    let key = unquote_yaml_scalar(k);
                    let val = unquote_yaml_scalar(v);
                    if key.eq_ignore_ascii_case("model_name") {
                        item_model_name = val.to_string();
                    } else if key.eq_ignore_ascii_case("model") {
                        item_targets.push(val.to_string());
                    }
                }
                continue;
            }
            if in_item {
                if let Some((k, v)) = split_yaml_kv(trimmed) {
                    let key = unquote_yaml_scalar(k);
                    let val = unquote_yaml_scalar(v);
                    if key.eq_ignore_ascii_case("model_name") {
                        item_model_name = val.to_string();
                    } else if key.eq_ignore_ascii_case("model") {
                        item_targets.push(val.to_string());
                    }
                }
            }
            continue;
        }

        if in_fallbacks && indent <= fallbacks_indent {
            in_fallbacks = false;
            in_reasoning_fallback = false;
        }

        if !in_fallbacks {
            if let Some((k, rest)) = split_yaml_kv(trimmed) {
                let key = unquote_yaml_scalar(k).to_ascii_lowercase();
                if key.ends_with("fallbacks") {
                    if rest.to_ascii_lowercase().contains("reasoning")
                        && has_forbidden_free_cloud_target(rest)
                    {
                        return false;
                    }
                    in_fallbacks = true;
                    fallbacks_indent = indent;
                    in_reasoning_fallback = false;
                }
            }
            continue;
        }

        let after_dash = if trimmed == "-" || trimmed.starts_with("- ") {
            trimmed.strip_prefix('-').unwrap_or("").trim()
        } else {
            trimmed
        };

        if after_dash.starts_with('{') {
            if after_dash.to_ascii_lowercase().contains("reasoning")
                && has_forbidden_free_cloud_target(after_dash)
            {
                return false;
            }
            continue;
        }

        if let Some((k, rest)) = split_yaml_kv(after_dash) {
            let key = unquote_yaml_scalar(k);
            if key.eq_ignore_ascii_case("reasoning") {
                in_reasoning_fallback = true;
                reasoning_fallback_indent = indent;
                if has_forbidden_free_cloud_target(rest) {
                    return false;
                }
            } else if indent <= reasoning_fallback_indent || trimmed.starts_with("- ") {
                in_reasoning_fallback = false;
            }
        } else if in_reasoning_fallback {
            if indent <= reasoning_fallback_indent {
                in_reasoning_fallback = false;
            } else if has_forbidden_free_cloud_target(after_dash) {
                return false;
            }
        }
    }

    flush_item(&mut in_item, &mut item_model_name, &mut item_targets)
}

fn has_any_free_cloud_key(dirs: &[PathBuf]) -> bool {
    let Some(saved_keys) = saved(dirs.iter().cloned()) else {
        return false;
    };
    ["Gemini", "Groq", "NVIDIA NIM", "OpenRouter"]
        .iter()
        .any(|provider| saved_keys[*provider].as_bool() == Some(true))
}

fn find_litellm_config(dirs: &[PathBuf]) -> Option<PathBuf> {
    dirs.iter().find_map(|dir| {
        [
            dir.join("router").join("litellm_config.yaml"),
            dir.join("litellm_config.yaml"),
        ]
        .into_iter()
        .find(|p| p.is_file())
    })
}

fn has_verified_free_cloud_in(router_reachable: bool, dirs: &[PathBuf]) -> bool {
    if !router_reachable {
        return false;
    }
    if !has_any_free_cloud_key(dirs) {
        return false;
    }
    if let Some(cfg_path) = find_litellm_config(dirs) {
        let Ok(yaml) = std::fs::read_to_string(cfg_path) else {
            return false;
        };
        if !litellm_reasoning_is_clean_free_cloud(&yaml) {
            return false;
        }
    }
    true
}

fn has_verified_free_cloud_on(addr: SocketAddr, dirs: &[PathBuf]) -> bool {
    has_verified_free_cloud_in(listening(addr), dirs)
}

pub(crate) fn has_verified_free_cloud(home: &Path) -> bool {
    let dirs: Vec<PathBuf> = directories(home).collect();
    has_verified_free_cloud_on(ROUTER, &dirs)
}

fn enabled(value: Option<&str>) -> bool {
    value != Some("0")
}

pub(crate) fn autostart(home: PathBuf) {
    if !cfg!(test) && enabled(env::var("OSMINIAI_AUTOSTART_FREE_STACK").ok().as_deref()) {
        let _ = thread::Builder::new().spawn(move || {
            if !listening(ROUTER) {
                start(&home);
            }
        });
    }
}

const ROUTER: SocketAddr = SocketAddr::V4(std::net::SocketAddrV4::new(
    std::net::Ipv4Addr::LOCALHOST,
    4000,
));
fn listening(addr: SocketAddr) -> bool {
    TcpStream::connect_timeout(&addr, Duration::from_millis(250)).is_ok()
}

fn command(script: &Path) -> Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let mut cmd = if script.ends_with(SCRIPTS[0]) {
            let mut cmd = Command::new("powershell.exe");
            cmd.args([
                "-NoProfile",
                "-ExecutionPolicy",
                "Bypass",
                "-WindowStyle",
                "Hidden",
                "-File",
            ])
            .arg(script);
            cmd
        } else {
            let mut cmd = Command::new("cmd.exe");
            cmd.args(["/D", "/C", "start-router.bat"]);
            cmd
        };
        cmd.creation_flags(0x08000000);
        cmd
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let mut cmd = Command::new("bash");
        cmd.arg(script);
        // setsid is async-signal-safe and detaches from the controlling terminal.
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() < 0 {
                    Err(std::io::Error::last_os_error())
                } else {
                    Ok(())
                }
            });
        }
        cmd
    }
}

pub(super) fn start(home: &Path) -> Value {
    // Serialize probes and cover the delay before LiteLLM binds its socket.
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    let script = launcher(home);
    let running = listening(ROUTER);
    let (started, message) = match &script {
        _ if running => {
            *last = None;
            (false, "Switchboard address in use. Click Refresh.")
        }
        None => (false, "No configured Free AI Stack found."),
        Some(_) if last.is_some_and(|t| t.elapsed() < Duration::from_secs(30)) => {
            (false, "Already starting. Try Refresh in a moment.")
        }
        Some(path) => {
            let parent = path.parent().unwrap();
            let root = if path.ends_with(SCRIPTS[0]) {
                parent.parent().unwrap()
            } else {
                parent
            };
            match command(path)
                .current_dir(root)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
            {
                Ok(mut child) => {
                    *last = Some(Instant::now());
                    let _ = thread::Builder::new().spawn(move || {
                        let _ = child.wait();
                    });
                    (true, "Starting the switchboard. Try Refresh in a moment.")
                }
                Err(_) => (false, "Start failed. Try starting it by hand."),
            }
        }
    };
    json!({"started":started,"already_running":running,"configured":script.is_some(),"message":message})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setup_message_is_identical_everywhere() {
        let message = include_str!("../ui.html")
            .split_once("id=\"stack-prompt\" class=\"setup-message\">")
            .unwrap()
            .1
            .split_once("</p>")
            .unwrap()
            .0;
        assert!(message.starts_with("Set up my OSminiAI workstation"));
        for doc in [
            include_str!("../../README.md"),
            include_str!("../../free-ai-stack/README.md"),
            include_str!("../../free-ai-stack/AI-INSTALL-PROMPT.md"),
            include_str!("../../docs/proposed-public-setup-page.md"),
        ] {
            let lines: Vec<_> = doc.lines().collect();
            assert!(lines.windows(3).any(|w| w == ["```text", message, "```"]));
        }
        for source in [
            include_str!("../../skills/setup-free-stack.json"),
            include_str!("../../free-ai-stack/skills/setup-free-stack.json"),
            include_str!("../../free-ai-stack/osminiai-skill/setup-free-stack.json"),
        ] {
            let skill: Value = serde_json::from_str(source).unwrap();
            assert_eq!(skill["steps"][0]["args"]["content"], message);
        }
    }
    #[test]
    fn settings_only_reveal_presence() {
        let tmp = tempfile::tempdir().unwrap();
        let check = || saved(std::iter::once(tmp.path().to_owned()));
        assert_eq!(check(), None);
        std::fs::write(tmp.path().join(".env"), "\u{feff}export GEMINI_API_KEY=test\n# GROQ_API_KEY=test\nNVIDIA_NIM_API_KEY='' # empty\nOPENROUTER_API_KEY=\"\"\nMODAL_LLM_BASE_URL=test\nMODAL_3D_URL=test").unwrap();
        let expected = json!({
            "Gemini": true, "Groq": false, "NVIDIA NIM": false,
            "OpenRouter": false
        });
        assert_eq!(check(), Some(expected));
    }
    #[test]
    fn saved_prefers_discovered_stack_over_stray_env() {
        let tmp = tempfile::tempdir().unwrap();
        let stray = tmp.path().join("stray");
        let real = tmp.path().join("real");
        std::fs::create_dir_all(&stray).unwrap();
        std::fs::write(stray.join(".env"), "OPENROUTER_API_KEY=stray-key\n").unwrap();

        for file in [SCRIPTS[0], VENV] {
            let p = real.join(file);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, "").unwrap();
        }
        std::fs::write(
            real.join(".env"),
            "GEMINI_API_KEY=real-gemini\nGROQ_API_KEY=real-groq\n",
        )
        .unwrap();

        assert_eq!(
            saved([stray, real].into_iter()),
            Some(json!({
                "Gemini": true,
                "Groq": true,
                "NVIDIA NIM": false,
                "OpenRouter": false,
            }))
        );
    }
    #[test]
    fn discovery_requires_config_and_prefers_override() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let kit = home.join("free-ai-stack");
        let custom = home.join("custom");
        let find = || discover(candidates(home, Some(custom.clone()), None, None));
        for dir in [&kit, &custom] {
            for file in [SCRIPTS[0], VENV] {
                let p = dir.join(file);
                std::fs::create_dir_all(p.parent().unwrap()).unwrap();
                std::fs::write(p, "").unwrap();
            }
            if dir == &kit {
                assert!(find().is_none())
            } else {
                assert_eq!(find(), Some(kit.join(SCRIPTS[0])))
            }
            std::fs::write(dir.join(".env"), "").unwrap();
            assert_eq!(find(), Some(dir.join(SCRIPTS[0])));
        }
    }
    #[test]
    fn opt_out() {
        assert!(enabled(None));
        assert!(!enabled(Some("0")));
        assert!(enabled(Some("1")));
    }
    #[test]
    fn detects_listener() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        assert!(listening(listener.local_addr().unwrap()));
    }

    #[test]
    fn has_verified_free_cloud_checks_port_keys_and_config() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let open_addr = listener.local_addr().unwrap();

        let closed_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let closed_addr = closed_listener.local_addr().unwrap();
        drop(closed_listener);

        let tmp = tempfile::tempdir().unwrap();
        let stack_dir = tmp.path().join("free-ai-stack");
        std::fs::create_dir_all(stack_dir.join("router")).unwrap();
        let dirs = vec![stack_dir.clone()];

        // 1. Port open without any .env / keys -> false.
        assert!(!has_verified_free_cloud_on(open_addr, &dirs));

        // 2. Port open with empty keys -> false.
        std::fs::write(
            stack_dir.join(".env"),
            "GEMINI_API_KEY=\nGROQ_API_KEY=\"\"\nNVIDIA_NIM_API_KEY=''\nOPENROUTER_API_KEY=\n",
        )
        .unwrap();
        assert!(!has_verified_free_cloud_on(open_addr, &dirs));

        // 3. With a real free cloud key + bundled clean litellm_config.yaml:
        //    - closed router port -> false
        //    - open router port -> true
        std::fs::write(stack_dir.join(".env"), "GEMINI_API_KEY=test-free-key\n").unwrap();
        std::fs::write(
            stack_dir.join("router").join("litellm_config.yaml"),
            include_str!("../../free-ai-stack/router/litellm_config.yaml"),
        )
        .unwrap();
        assert!(!has_verified_free_cloud_on(closed_addr, &dirs));
        assert!(has_verified_free_cloud_on(open_addr, &dirs));

        // 4. Config routing `reasoning` to local-private, ollama, paid models, or burst-llm
        //    (either as deployment or fallback) -> false!
        for bad_cfg in [
            "model_list:\n  - model_name: reasoning\n    litellm_params:\n      model: local-private\n",
            "model_list:\n  - model_name: reasoning\n    litellm_params:\n      model: ollama_chat/qwen3:8b\n",
            "model_list:\n  - model_name: reasoning\n    litellm_params:\n      model: openai/gpt-4o\n",
            "model_list:\n  - model_name: reasoning\n    litellm_params:\n      model: anthropic/claude-3-5-sonnet\n",
            "model_list:\n  - model_name: reasoning\n    litellm_params:\n      model: burst-llm\n",
            "model_list:\n  - model_name: reasoning\n    litellm_params:\n      model: gemini/gemini-2.5-flash\nlitellm_settings:\n  fallbacks:\n    - reasoning: [\"fast\", \"local-private\"]\n",
            "model_list:\n  - model_name: reasoning\n    litellm_params:\n      model: gemini/gemini-2.5-flash\nlitellm_settings:\n  fallbacks:\n    - reasoning:\n      - fast\n      - ollama/qwen3:8b\n",
            "model_list:\n  - model_name: reasoning\n    litellm_params:\n      model: gemini/gemini-2.5-flash\nlitellm_settings:\n  fallbacks:\n    - reasoning: [\"burst-llm\"]\n",
        ] {
            std::fs::write(
                stack_dir.join("router").join("litellm_config.yaml"),
                bad_cfg,
            )
            .unwrap();
            assert!(
                !has_verified_free_cloud_on(open_addr, &dirs),
                "expected false for bad config:\n{bad_cfg}"
            );
        }

        // 5. Public helper with empty home and closed port 4000 returns false (or no keys).
        let empty_home = tempfile::tempdir().unwrap();
        assert!(!has_verified_free_cloud_in(
            true,
            &[empty_home.path().join("free-ai-stack")]
        ));
        let _ = has_verified_free_cloud(empty_home.path());
    }
}
