//! Recommend a model for an OSminiAI agent.
//!
//! Transparent rules that run on this PC. No AI call is made to recommend.
//! Other code (the dashboard, AI-guided setup, agent proposals) calls
//! [recommend] with a [Job] and the [Setup] that [probe] measured.
//! The rules are rules of thumb plus the small checks recorded in
//! MEASURED; they never claim a model is "best" beyond that.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{path::Path, process::Command, time::Duration};

pub const STACK: &str = "http://127.0.0.1:4000/v1";

/// Plain names, matching the labels used in the Agents model picker.
pub fn label(model: &str) -> &'static str {
    match model {
        "reason-fast" => "Free cloud · Quick answers",
        "reason-smart" => "Free cloud · Reasoning",
        "reason-deep" => "Free cloud · Same reasoning AI",
        "local-private" => "Private local AI · Ollama",
        _ => "Custom model",
    }
}

/// What the small sample checks on one PC found (Dec 29, 2026). Shown as
/// measured notes, not as a general ranking.
pub const MEASURED: &str = "Measured once on one PC with small made-up sample jobs: the free cloud choices answered in about 0.2 to 39 seconds and followed the agents' rules. The private local model took about 4 to 71 seconds, twice gave a blank answer on a file-checking job, and once made up a name that was not in the files. Speeds change during the day.";

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Job {
    pub name: String,
    /// Job description and instructions (the agent's system prompt).
    pub instructions: String,
    /// "private", "not-private", or empty when the person has not answered.
    pub privacy: String,
    pub read_workspace_chat: bool,
    pub read_workspace_files: bool,
    /// off, read-only, ask or auto.
    pub tool_mode: String,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct LocalModel {
    pub name: String,
    pub size_gb: f64,
    /// Some(true) fits in graphics memory, Some(false) does not, None unknown.
    pub fits_gpu: Option<bool>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Setup {
    pub router: bool,
    pub ollama: bool,
    pub models: Vec<LocalModel>,
    pub gpu: bool,
    pub gpu_memory_gb: Option<f64>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Choice {
    pub model: String,
    pub label: String,
    /// Where the work goes, in plain words.
    pub where_it_goes: String,
    /// False when this choice is not set up or not responding right now.
    pub ready: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct Recommendation {
    pub model: String,
    pub label: String,
    pub reason: String,
    pub privacy_note: String,
    /// "private", "not-private" or "unclear".
    pub privacy: String,
    /// One plain question to ask when privacy is unclear.
    pub question: Option<String>,
    pub runner_up: Option<Choice>,
    pub job_type: String,
    pub ready: bool,
    pub setup_note: Option<String>,
    pub notes: Vec<String>,
    /// Always false: a recommendation never changes a saved agent by itself.
    pub changes_saved_agent: bool,
}

fn choice(model: &str, setup: &Setup) -> Choice {
    let ready = match model {
        "local-private" => setup.ollama && !setup.models.is_empty(),
        _ => setup.router,
    };
    let where_it_goes = match model {
        "local-private" => "Stays on this PC (Ollama). Nothing is sent to the cloud.",
        _ => "Goes to free online AI services.",
    };
    Choice {
        model: model.into(),
        label: label(model).into(),
        where_it_goes: where_it_goes.into(),
        ready,
    }
}

const PRIVATE_WORDS: &[&str] = &[
    "private",
    "personal",
    "adult",
    "18+",
    "nsfw",
    "nude",
    "naked",
    "explicit",
    "sexual",
    "erotic",
    "roguecard",
    "medical",
    "health record",
    "password",
    "confidential",
    "finance",
    "bank",
    "diary",
    "journal",
];
const PUBLIC_WORDS: &[&str] = &["public", "not private", "nothing private", "no private"];

fn has_any(text: &str, words: &[&str]) -> bool {
    words.iter().any(|w| text.contains(w))
}

/// Classify privacy: the person's answer wins, except that adult or private
/// wording in the job always keeps the job private.
pub fn privacy_of(job: &Job) -> &'static str {
    let text = format!("{} {}", job.name, job.instructions).to_lowercase();
    let looks_private = has_any(&text, PRIVATE_WORDS);
    match job.privacy.trim().to_ascii_lowercase().as_str() {
        "private" | "yes" => "private",
        _ if looks_private => "private",
        "not-private" | "no" => "not-private",
        _ if text.trim().is_empty() => "unclear",
        // Reading Team chat or workspace files can pull in private or adult
        // material the instructions do not mention, so treat it as unclear.
        _ if job.read_workspace_chat || job.read_workspace_files => "unclear",
        _ if has_any(&text, PUBLIC_WORDS) => "not-private",
        _ => "unclear",
    }
}

pub fn job_type(job: &Job) -> &'static str {
    let text = format!("{} {}", job.name, job.instructions).to_lowercase();
    let tools = job.tool_mode != "off"
        && (job.read_workspace_chat
            || job.read_workspace_files
            || has_any(
                &text,
                &["file", "folder", "workspace", "read ", "look in", "list "],
            ));
    if has_any(
        &text,
        &[
            "code",
            "coding",
            "script",
            "program",
            "debug",
            "rust",
            "javascript",
            "python",
        ],
    ) {
        "coding"
    } else if tools {
        "needs tools"
    } else if has_any(
        &text,
        &["long document", "long text", "many pages", "transcript"],
    ) {
        "long input"
    } else if has_any(
        &text,
        &[
            "plan", "analy", "review", "check", "compare", "release", "digest", "polish",
        ],
    ) {
        "planning/analysis"
    } else {
        "quick text"
    }
}

fn local_fit_note(setup: &Setup) -> String {
    if !setup.ollama {
        return "Ollama is not responding on this PC, so the private local AI cannot answer until Ollama is started.".into();
    }
    let Some(m) = setup.models.first() else {
        return "Ollama is running but has no chat model installed, so the private local AI cannot answer yet.".into();
    };
    match (m.fits_gpu, setup.gpu) {
        (_, false) => format!(
            "No graphics card was found, so {} runs on the processor and can be slow.",
            m.name
        ),
        (Some(false), _) => format!(
            "{} ({:.1} GB) is larger than the graphics card memory{}, so part of it runs on the processor and it can be slow.",
            m.name,
            m.size_gb,
            setup
                .gpu_memory_gb
                .map(|g| format!(" ({g:.0} GB)"))
                .unwrap_or_default()
        ),
        (Some(true), _) => format!(
            "{} ({:.1} GB) fits in the graphics card memory.",
            m.name, m.size_gb
        ),
        (None, _) => format!("Installed local model: {}.", m.name),
    }
}

/// Recommend a model. Pure: it only reads its inputs.
pub fn recommend(job: &Job, setup: &Setup) -> Recommendation {
    let privacy = privacy_of(job);
    let kind = job_type(job);
    let local = choice("local-private", setup);
    let fast = choice("reason-fast", setup);
    let smart = choice("reason-smart", setup);
    let mut notes = vec![
        "Rule of thumb, not a ranking: these are simple rules run on this PC, with no AI call."
            .to_string(),
        "Free cloud · Reasoning (reason-smart) and Free cloud · Same reasoning AI (reason-deep) currently use the same group of online models, so they behave the same.".to_string(),
        MEASURED.to_string(),
    ];
    let question = "Could this agent's job, or the files and Team chat it can read, include adult, private or personal material?";

    let (pick, runner, reason, privacy_note, ask) = if privacy != "not-private" {
        let why = if privacy == "private" {
            "This job looks private or adult, or you said it is private."
        } else {
            "It is not clear whether this job could include private or adult material, so the private choice is used until you say otherwise."
        };
        let runner = if privacy == "unclear" {
            Some(smart.clone())
        } else {
            None
        };
        (
            local.clone(),
            runner,
            format!("{why} Private local AI · Ollama keeps the job and anything it reads on this PC. It is usually slower than the free cloud choices."),
            "Private: the recommendation stays on this PC. Do not switch to a cloud choice unless you are sure nothing private or adult is involved.".to_string(),
            privacy == "unclear",
        )
    } else {
        let (pick, runner, why) = match kind {
            "quick text" => (
                fast.clone(),
                smart.clone(),
                "This looks like quick text work, so the quick-answers choice is the rule of thumb.",
            ),
            "coding" => (
                smart.clone(),
                fast.clone(),
                "Coding usually needs more careful reasoning, so the reasoning choice is the rule of thumb.",
            ),
            "needs tools" => (
                smart.clone(),
                fast.clone(),
                "This agent reads files or Team chat with tools, and the reasoning choice is the rule of thumb for that.",
            ),
            "long input" => (
                smart.clone(),
                local.clone(),
                "Long input needs careful reading, so the reasoning choice is the rule of thumb.",
            ),
            _ => (
                smart.clone(),
                fast.clone(),
                "Planning and analysis usually need more careful reasoning, so the reasoning choice is the rule of thumb.",
            ),
        };
        let (pick, runner, why) = if !pick.ready && local.ready {
            (
                local.clone(),
                pick.clone(),
                "The free cloud switchboard is not responding, so the private local AI is suggested because it is available.".to_string(),
            )
        } else {
            (pick, runner, why.to_string())
        };
        (
            pick,
            Some(runner),
            format!("{why} You said this job is not private."),
            "Not private: free cloud choices send the job and anything the agent reads to online AI services.".to_string(),
            false,
        )
    };

    let mut setup_note = None;
    if !pick.ready {
        setup_note = Some(if pick.model == "local-private" {
            local_fit_note(setup)
        } else {
            "The Free AI Stack switchboard (port 4000) is not responding, so this choice cannot answer until it is started.".into()
        });
    } else if pick.model == "local-private" {
        notes.push(local_fit_note(setup));
    }
    if privacy != "not-private" && !local.ready && setup_note.is_none() {
        setup_note = Some(local_fit_note(setup));
    }
    Recommendation {
        model: pick.model.clone(),
        label: pick.label.clone(),
        reason,
        privacy_note,
        privacy: privacy.into(),
        question: ask.then(|| question.to_string()),
        runner_up: runner.filter(|r| r.model != pick.model),
        job_type: kind.into(),
        ready: pick.ready,
        setup_note,
        notes,
        changes_saved_agent: false,
    }
}

#[cfg(any(windows, test))]
fn is_software_windows_adapter(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    lower.is_empty()
        || lower.contains("microsoft basic display adapter")
        || lower.contains("microsoft basic render driver")
        || lower.contains("microsoft remote display adapter")
}

#[cfg(any(windows, test))]
pub(crate) fn parse_windows_gpu_output(text: &str) -> (bool, Option<f64>) {
    let mut found_real_gpu = false;
    let mut max_bytes: u64 = 0;
    let mut unnamed_max_bytes: u64 = 0;

    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        let (name_raw, mem_raw) = line
            .split_once('|')
            .or_else(|| line.split_once('\t'))
            .unwrap_or((line, ""));
        let name = name_raw.trim();
        let bytes = mem_raw.trim().parse::<u64>().ok().filter(|&b| b > 0);
        if name.is_empty() {
            if let Some(b) = bytes {
                unnamed_max_bytes = unnamed_max_bytes.max(b);
            }
            continue;
        }
        if is_software_windows_adapter(name) {
            continue;
        }
        found_real_gpu = true;
        if let Some(b) = bytes {
            max_bytes = max_bytes.max(b);
        }
    }

    if !found_real_gpu {
        return (false, None);
    }
    let best_bytes = max_bytes.max(unnamed_max_bytes);
    if best_bytes == 0 {
        return (true, None);
    }
    let gb = ((best_bytes as f64 / (1024.0 * 1024.0 * 1024.0)) * 10.0).round() / 10.0;
    (true, Some(gb))
}

fn gpu_memory() -> (bool, Option<f64>) {
    let mut nvidia = Command::new("nvidia-smi");
    nvidia.args(["--query-gpu=memory.total", "--format=csv,noheader,nounits"]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        nvidia.creation_flags(0x0800_0000);
    }
    if let Ok(o) = nvidia.output() {
        if o.status.success() {
            let text = String::from_utf8_lossy(&o.stdout);
            if let Some(mb) = text
                .lines()
                .next()
                .and_then(|l| l.trim().parse::<f64>().ok())
            {
                return (true, Some(mb / 1024.0));
            }
        }
    }
    if std::env::var_os("OSMINIAI_NO_GPU").is_some() {
        return (false, None);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const SCRIPT: &str = r#"
$ErrorActionPreference = 'SilentlyContinue'
Get-CimInstance Win32_VideoController | ForEach-Object {
    "$($_.Name)|$($_.AdapterRAM)"
}
Get-ItemProperty 'HKLM:\SYSTEM\ControlSet001\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}\*' | ForEach-Object {
    $n = $_.DriverDesc
    if (-not $n) { $n = $_.'HardwareInformation.AdapterString' }
    $m = $_.'HardwareInformation.qwMemorySize'
    if ($m -is [byte[]]) { $m = [BitConverter]::ToUInt64($m, 0) }
    if ($n -or $m) { "$n|$m" }
}
"#;
        if let Ok(o) = Command::new("powershell.exe")
            .creation_flags(CREATE_NO_WINDOW)
            .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command", SCRIPT])
            .output()
        {
            if o.status.success() {
                return parse_windows_gpu_output(&String::from_utf8_lossy(&o.stdout));
            }
        }
        (false, None)
    }
    #[cfg(not(windows))]
    {
        (Path::new("/dev/dri").exists(), None)
    }
}

/// Check what is set up and responding. Read-only, local requests only.
pub async fn probe() -> Setup {
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(2))
        .build()
        .ok();
    let mut setup = Setup::default();
    if let Some(c) = client {
        setup.router = c
            .get("http://127.0.0.1:4000/health/liveliness")
            .send()
            .await
            .is_ok_and(|r| r.status().is_success());
        if let Ok(r) = c.get("http://127.0.0.1:11434/api/tags").send().await {
            if r.status().is_success() {
                setup.ollama = true;
                let v: Value = r.json().await.unwrap_or_default();
                for m in v["models"].as_array().into_iter().flatten() {
                    let name = m["name"].as_str().unwrap_or("");
                    if name.is_empty() || name.contains("cloud") || name.contains("embed") {
                        continue;
                    }
                    setup.models.push(LocalModel {
                        name: name.into(),
                        size_gb: m["size"].as_f64().unwrap_or(0.0) / 1e9,
                        fits_gpu: None,
                    });
                }
            }
        }
    }
    let (gpu, mem) = tokio::task::spawn_blocking(gpu_memory)
        .await
        .unwrap_or((false, None));
    setup.gpu = gpu;
    setup.gpu_memory_gb = mem;
    for m in &mut setup.models {
        m.fits_gpu = match (gpu, mem) {
            (false, _) => Some(false),
            (true, Some(g)) => Some(m.size_gb * 1.15 < g),
            _ => None,
        };
    }
    setup
}

/// Choices the optional comparison may call, and where each request goes.
pub fn test_plan(job: &Job, setup: &Setup, _legacy_allow_modal: bool) -> Value {
    let privacy = privacy_of(job);
    let mut models = vec![];
    if privacy == "not-private" && setup.router {
        models.push("reason-fast");
        models.push("reason-smart");
    }
    if setup.ollama && !setup.models.is_empty() {
        models.push("local-private");
    }
    let choices: Vec<Choice> = models.iter().map(|m| choice(m, setup)).collect();
    let cloud = choices.iter().filter(|c| c.model != "local-private").count();
    json!({
        "privacy": privacy,
        "requests": choices.len(),
        "choices": choices,
        "summary": format!(
            "This sends {} short request{}: {} to online AI services and {} to the private local AI on this PC.{}",
            choices.len(),
            if choices.len() == 1 { "" } else { "s" },
            cloud,
            choices.len() - cloud,
            if privacy != "not-private" { " Cloud choices are left out because the job may be private or adult, or that is not clear yet." } else { "" }
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup_all() -> Setup {
        Setup {
            router: true,
            ollama: true,
            models: vec![LocalModel {
                name: "local:9b".into(),
                size_gb: 6.5,
                fits_gpu: Some(true),
            }],
            gpu: true,
            gpu_memory_gb: Some(8.0),
        }
    }
    fn job(text: &str) -> Job {
        Job {
            name: "Helper".into(),
            instructions: text.into(),
            tool_mode: "off".into(),
            ..Job::default()
        }
    }

    #[test]
    fn private_or_adult_always_local_never_cloud() {
        for text in [
            "Write adult story scenes",
            "RogueCard voice lines",
            "Summarize my private notes",
            "NSFW image captions",
        ] {
            for answer in ["", "private", "not-private"] {
                let mut j = job(text);
                j.privacy = answer.into();
                let r = recommend(&j, &setup_all());
                assert_eq!(r.model, "local-private", "{text} / {answer}");
                assert!(r
                    .runner_up
                    .as_ref()
                    .is_none_or(|c| c.model == "local-private"));
                let plan = test_plan(&j, &setup_all(), true);
                assert!(plan["choices"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(|c| c["model"] == "local-private"));
            }
        }
    }

    #[test]
    fn unclear_defaults_to_local_and_asks() {
        let mut j = job("Help with workspace tasks.");
        j.read_workspace_files = true;
        j.tool_mode = "read-only".into();
        let r = recommend(&j, &setup_all());
        assert_eq!(r.privacy, "unclear");
        assert_eq!(r.model, "local-private");
        assert!(r.question.is_some());
        let blank = recommend(&Job::default(), &setup_all());
        assert_eq!(blank.model, "local-private");
        assert!(blank.question.is_some());
    }

    #[test]
    fn not_private_uses_job_type_rule_of_thumb() {
        let mut j = job("Answer short quick questions");
        j.privacy = "not-private".into();
        assert_eq!(recommend(&j, &setup_all()).model, "reason-fast");
        let mut j = job("Plan and review the weekly release checklist");
        j.privacy = "not-private".into();
        let r = recommend(&j, &setup_all());
        assert_eq!(r.model, "reason-smart");
        assert_eq!(r.runner_up.unwrap().model, "reason-fast");
        assert!(r.notes.iter().any(|n| n.contains("reason-deep")));
        assert!(!r.changes_saved_agent);
    }

    #[test]
    fn offline_or_missing_services_are_reported() {
        let mut j = job("Plan the release checklist");
        j.privacy = "not-private".into();
        let mut s = setup_all();
        s.router = false;
        let r = recommend(&j, &s);
        assert_eq!(r.model, "local-private");
        let j = job("Private notes");
        let mut s = setup_all();
        s.ollama = false;
        let r = recommend(&j, &s);
        assert_eq!(r.model, "local-private");
        assert!(!r.ready);
        assert!(r.setup_note.unwrap().contains("Ollama"));
        let mut s = setup_all();
        s.models.clear();
        assert!(!recommend(&j, &s).ready);
        let plan = test_plan(&j, &s, false);
        assert_eq!(plan["requests"], 0);
    }

    #[test]
    fn no_gpu_is_noted() {
        let mut s = setup_all();
        s.gpu = false;
        s.gpu_memory_gb = None;
        s.models[0].fits_gpu = Some(false);
        let r = recommend(&job("Private notes"), &s);
        assert_eq!(r.model, "local-private");
        assert!(r.notes.iter().any(|n| n.contains("No graphics card")));
    }

    #[test]
    fn comparisons_never_use_modal_even_for_legacy_requests() {
        let mut j = job("Plan public release notes");
        j.privacy = "not-private".into();
        assert_eq!(test_plan(&j, &setup_all(), false)["requests"], 3);
        let plan = test_plan(&j, &setup_all(), true);
        assert_eq!(plan, test_plan(&j, &setup_all(), false));
        assert!(!plan.to_string().contains("burst-llm"));
        let p = job("Private notes");
        assert_eq!(test_plan(&p, &setup_all(), true)["requests"], 1);
    }

    #[test]
    fn parse_windows_gpu_output_detects_amd_intel_and_large_vram() {
        // AMD Radeon with 8 GB VRAM
        assert_eq!(
            parse_windows_gpu_output("AMD Radeon RX 6600|8589934592\n"),
            (true, Some(8.0))
        );
        // Intel Arc with AdapterRAM capped at ~4 GB and registry qwMemorySize at 16 GB
        let intel = "\
Intel(R) Arc(TM) A770 Graphics|4293918720
Intel(R) Arc(TM) A770 Graphics|17179869184
";
        assert_eq!(parse_windows_gpu_output(intel), (true, Some(16.0)));
        // Larger discrete GPU wins over integrated GPU
        let dual = "\
Intel(R) UHD Graphics 770|134217728
AMD Radeon RX 7900 XTX|4293918720
AMD Radeon RX 7900 XTX|25769803776
";
        assert_eq!(parse_windows_gpu_output(dual), (true, Some(24.0)));
        // Real GPU with missing VRAM reports (true, None)
        assert_eq!(
            parse_windows_gpu_output("AMD Radeon(TM) Graphics|\n"),
            (true, None)
        );
        // Software adapters are ignored
        let software_only = "\
Microsoft Basic Display Adapter|0
Microsoft Basic Render Driver|1073741824
Microsoft Remote Display Adapter|2147483648
";
        assert_eq!(parse_windows_gpu_output(software_only), (false, None));
        // Real GPU alongside software adapter still detected
        let mixed = "\
Microsoft Basic Display Adapter|4294967296
Intel(R) Arc(TM) A380 Graphics|6442450944
";
        assert_eq!(parse_windows_gpu_output(mixed), (true, Some(6.0)));
        // Empty input
        assert_eq!(parse_windows_gpu_output(""), (false, None));
        assert_eq!(parse_windows_gpu_output("   \n\n"), (false, None));
    }
}

// ----- HTTP routes for the dashboard and for AI assistants -----

use axum::{extract::State, http::StatusCode, Json};
type Error = (StatusCode, Json<Value>);

fn stack_key(home: &Path) -> Option<String> {
    if let Ok(k) = std::env::var("LITELLM_MASTER_KEY") {
        return Some(k);
    }
    super::stack::directories(home).find_map(|dir| {
        std::fs::read_to_string(dir.join(".env"))
            .ok()?
            .lines()
            .find_map(|line| {
                let (name, val) = line.trim_start_matches('\u{feff}').trim().split_once('=')?;
                (name.trim() == "LITELLM_MASTER_KEY")
                    .then(|| val.trim().trim_matches(['"', '\'']).to_owned())
            })
    })
}

/// POST /api/agents/recommend: suggest a model. Read-only; never saves.
pub(crate) async fn recommend_route(Json(job): Json<Job>) -> Json<Value> {
    let setup = probe().await;
    let rec = recommend(&job, &setup);
    let plan = test_plan(&job, &setup, false);
    Json(json!({"recommendation": rec, "setup": setup, "test_plan": plan}))
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct TestAsk {
    #[serde(flatten)]
    pub job: Job,
    /// Short made-up sample message to send to each choice.
    pub sample: String,
    /// Ignored for compatibility with older dashboards.
    pub allow_modal: bool,
    /// Must be true: the person confirmed the request count and destinations.
    pub confirm: bool,
}

/// GET /api/agents/recommend/test: how many requests a comparison would send.
pub(crate) async fn test_plan_route() -> Json<Value> {
    let setup = probe().await;
    Json(json!({"setup": setup, "note": "POST a job to see the request count for that job."}))
}

fn lane(model: &str) -> &str {
    match model {
        "reason-fast" => "fast",
        "reason-smart" | "reason-deep" => "reasoning",
        m => m,
    }
}

/// POST /api/agents/recommend/test: run one short sample on each suitable choice.
pub(crate) async fn test_route(
    State(s): State<crate::dashboard::DashboardState>,
    Json(q): Json<TestAsk>,
) -> Result<Json<Value>, Error> {
    let bad = |m: &str| (StatusCode::BAD_REQUEST, Json(json!({"error": m})));
    if !q.confirm {
        return Err(bad("Confirm the request count and destinations before testing."));
    }
    let sample = q.sample.trim();
    if sample.is_empty() || sample.len() > 2000 {
        return Err(bad("Give a short sample message of 1 to 2000 bytes."));
    }
    let setup = probe().await;
    let plan = test_plan(&q.job, &setup, q.allow_modal);
    let privacy = privacy_of(&q.job);
    let key = stack_key(&s.kernel.config().home);
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(150))
        .build()
        .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error":"client"}))))?;
    let instructions: String = q.job.instructions.chars().take(4000).collect();
    let mut runs = vec![];
    for c in plan["choices"].as_array().into_iter().flatten() {
        let model = c["model"].as_str().unwrap_or("").to_string();
        // Safety net: never send a possibly private job to a cloud choice.
        if privacy != "not-private" && model != "local-private" {
            continue;
        }
        if model == "burst-llm" {
            continue;
        }
        let mut messages = vec![];
        if !instructions.trim().is_empty() {
            messages.push(json!({"role":"system","content": instructions}));
        }
        messages.push(json!({"role":"user","content": sample}));
        let mut req = client
            .post(format!("{STACK}/chat/completions"))
            .json(&json!({"model": lane(&model), "messages": messages, "max_tokens": 700}));
        if let Some(k) = &key {
            req = req.bearer_auth(k);
        }
        let started = std::time::Instant::now();
        let result = req.send().await;
        let seconds = (started.elapsed().as_secs_f64() * 10.0).round() / 10.0;
        let (answer, error) = match result {
            Ok(r) if r.status().is_success() => {
                let v: Value = r.json().await.unwrap_or_default();
                let text = v["choices"][0]["message"]["content"].as_str().unwrap_or("").to_string();
                if text.trim().is_empty() {
                    (String::new(), Some("The model returned a blank answer.".to_string()))
                } else {
                    (text.chars().take(3000).collect(), None)
                }
            }
            Ok(r) => (String::new(), Some(format!("The model service answered with HTTP {}.", r.status().as_u16()))),
            Err(_) => (String::new(), Some("No answer (timed out or not reachable).".to_string())),
        };
        runs.push(json!({
            "model": model,
            "label": label(&model),
            "where_it_goes": c["where_it_goes"],
            "seconds": seconds,
            "answer": answer,
            "error": error,
        }));
    }
    Ok(Json(json!({"plan": plan, "results": runs})))
}
