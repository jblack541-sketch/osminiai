use super::*;
use std::process::Command;

#[derive(Default, Serialize, Deserialize, Clone, Debug)]
pub struct ResourceSnapshot {
    pub gpu_name: Option<String>,
    pub gpu_util_pct: Option<u32>,
    pub vram_used_mb: Option<u64>,
    pub vram_free_mb: Option<u64>,
    pub vram_total_mb: Option<u64>,
    pub cpu_util_pct: Option<u32>,
    pub ram_free_mb: Option<u64>,
    pub ram_total_mb: Option<u64>,
    pub heavy_apps: Vec<String>,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum LocalPolicy {
    Always,
    #[default]
    Idle,
    Never,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct LocalSettings {
    pub policy: LocalPolicy,
    pub settling_seconds: u64,
    pub max_gpu_util_pct: u32,
    pub max_cpu_util_pct: u32,
    pub min_free_ram_mb: u64,
    pub vram_headroom_mb: u64,
    pub heavy_app_names: Vec<String>,
}
impl Default for LocalSettings {
    fn default() -> Self {
        Self {
            policy: LocalPolicy::Idle,
            settling_seconds: 18,
            max_gpu_util_pct: 25,
            max_cpu_util_pct: 60,
            min_free_ram_mb: 2048,
            vram_headroom_mb: 512,
            heavy_app_names: vec![],
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct InstalledLocalModel {
    pub provider_id: String,
    pub name: String,
    pub size_mb: Option<u64>,
    pub context_tokens: Option<usize>,
}
#[derive(Clone, Copy, Debug)]
pub enum StepKind {
    Vision,
    Short,
    Summarize,
    Code,
}
#[derive(Debug)]
pub struct LocalDecision {
    pub prefer_local: bool,
    pub allow_local_fallback: bool,
    pub selected_model: Option<InstalledLocalModel>,
    pub reason: String,
}

impl ResourceSnapshot {
    pub(super) fn busy(&self, c: &LocalSettings) -> Option<(String, bool)> {
        if !self.heavy_apps.is_empty() {
            return Some((
                format!("Your GPU is busy ({})", self.heavy_apps.join(", ")),
                false,
            ));
        }
        if let Some(n) = self.gpu_util_pct.filter(|n| *n > c.max_gpu_util_pct) {
            return Some((format!("Your PC is busy (GPU {n}%)"), false));
        }
        if let Some(n) = self.cpu_util_pct.filter(|n| *n > c.max_cpu_util_pct) {
            return Some((format!("Your PC is busy (CPU {n}%)"), true));
        }
        if self.ram_free_mb.is_some_and(|n| n < c.min_free_ram_mb) {
            return Some(("Free RAM is low".into(), true));
        }
        None
    }
    pub fn summary(&self, c: &LocalSettings) -> String {
        let mut parts = vec![self.busy(c).map(|x| x.0).unwrap_or_else(|| {
            if self.cpu_util_pct.is_some() || self.gpu_util_pct.is_some() {
                "PC idle".into()
            } else {
                "PC load unavailable".into()
            }
        })];
        if let Some(n) = self.gpu_util_pct {
            parts.push(format!("GPU {n}%"))
        }
        if let Some(n) = self.vram_free_mb {
            parts.push(format!("{:.1} GB free VRAM", n as f64 / 1024.))
        }
        if let Some(n) = self.cpu_util_pct {
            parts.push(format!("CPU {n}%"))
        }
        parts.join(" · ")
    }
}

pub fn evaluate_local_routing(
    s: &ResourceSnapshot,
    c: &LocalSettings,
    models: &[InstalledLocalModel],
    kind: StepKind,
    min: usize,
) -> LocalDecision {
    evaluate_loaded(s, c, models, kind, min, &[])
}

#[derive(Deserialize)]
pub(super) struct LoadedModel {
    pub(super) name: String,
    pub(super) size: u64,
    pub(super) size_vram: u64,
    pub(super) context_length: Option<usize>,
}

pub(super) const REUSE_MIN_MB: u64 = 128;

impl LoadedModel {
    pub(super) fn resident(&self) -> bool {
        self.size > 0
            && self.size_vram > 0
            && self.size.saturating_sub(self.size_vram) <= 1024 * 1024
    }

    fn reusable(&self, model: &InstalledLocalModel, min: usize) -> bool {
        model.provider_id == "ollama"
            && model.name == self.name
            && self.size > 0
            && (self.resident() || self.context_length.is_none_or(|n| n >= min))
    }
}

pub(super) async fn loaded_models(p: &providers::Provider) -> Option<Vec<LoadedModel>> {
    let base = p.base_url.trim_end_matches('/').trim_end_matches("/v1");
    let req = local_client()?.get(format!("{base}/api/ps"));
    let data = ollama::auth(req, p)
        .timeout(Duration::from_millis(750))
        .send()
        .await
        .ok()?
        .error_for_status()
        .ok()?
        .json::<Value>()
        .await
        .ok()?;
    Some(
        data["models"]
            .as_array()?
            .iter()
            .filter_map(|m| serde_json::from_value(m.clone()).ok())
            .collect(),
    )
}

pub(super) fn evaluate_loaded(
    s: &ResourceSnapshot,
    c: &LocalSettings,
    models: &[InstalledLocalModel],
    kind: StepKind,
    min: usize,
    loaded: &[LoadedModel],
) -> LocalDecision {
    let reusable = |m: &InstalledLocalModel| loaded.iter().any(|l| l.reusable(m, min));
    let online = |why: &str, fallback| LocalDecision {
        prefer_local: false,
        allow_local_fallback: fallback,
        selected_model: None,
        reason: format!("{why}, using free online models"),
    };
    if c.policy == LocalPolicy::Never {
        return online("Local models are disabled", false);
    }
    let gpu = s.gpu_name.is_some() || s.vram_free_mb.is_some() || s.gpu_util_pct.is_some();
    let (free, reserve) = if gpu {
        (s.vram_free_mb, c.vram_headroom_mb)
    } else {
        (s.ram_free_mb, 1024)
    };
    let size = |m: &InstalledLocalModel| m.size_mb.unwrap_or(4096);
    let selected = models
        .iter()
        .filter(|m| {
            m.context_tokens.is_none_or(|n| n >= min)
                && (free.is_some_and(|n| {
                    n >= REUSE_MIN_MB
                        && loaded.iter().any(|l| {
                            l.resident()
                                && l.reusable(m, min)
                                && l.context_length.is_some_and(|ctx| ctx >= min)
                        })
                }) || free
                    .and_then(|n| n.checked_sub(reserve))
                    .is_some_and(|n| reusable(m) || size(m) <= n))
        })
        .max_by_key(|m| {
            (
                reusable(m),
                match kind {
                    StepKind::Vision => {
                        let name = m.name.to_ascii_lowercase();
                        (
                            ["vision", "llava", "-vl", "gemma3"]
                                .iter()
                                .any(|tag| name.contains(tag)),
                            size(m),
                        )
                    }
                    StepKind::Code => {
                        let name = m.name.to_ascii_lowercase();
                        (name.contains("code") || name.contains("coding"), size(m))
                    }
                    _ => (false, u64::MAX - size(m)),
                },
            )
        });
    if c.policy == LocalPolicy::Idle {
        if let Some((why, fallback)) = s.busy(c) {
            let mut d = online(&why, fallback);
            if fallback {
                d.selected_model = selected.cloned()
            }
            return d;
        }
        if selected.is_none() {
            return online(
                if models.is_empty() {
                    "No local models available"
                } else if models
                    .iter()
                    .all(|m| m.context_tokens.is_some_and(|n| n < min))
                {
                    "Local models need more context"
                } else if gpu {
                    "Not enough free VRAM for local models"
                } else {
                    "Not enough free RAM for local models"
                },
                true,
            );
        }
    }
    let why = if c.policy == LocalPolicy::Always {
        "Local models preferred"
    } else {
        "Your PC is idle"
    };
    let reason = match selected {
        Some(m) => {
            let provider = match m.provider_id.as_str() {
                "ollama" => "Ollama",
                "lmstudio" => "LM Studio",
                id => id,
            };
            format!("{why}, using local {provider} ({}) for this step", m.name)
        }
        None => format!("{why}, no confirmed memory fit"),
    };
    LocalDecision {
        prefer_local: true,
        allow_local_fallback: true,
        selected_model: selected.cloned(),
        reason,
    }
}

pub async fn discover_installed_local_models() -> Vec<InstalledLocalModel> {
    discover(&providers::defaults()).await
}

fn local_client() -> Option<reqwest::Client> {
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_millis(1500))
        .build()
        .ok()
}

pub(super) async fn discover(ps: &[providers::Provider]) -> Vec<InstalledLocalModel> {
    let Some(client) = local_client() else {
        return vec![];
    };
    let mut models = vec![];
    for p in ps.iter().filter(|p| p.enabled && p.is_local) {
        let base = p.base_url.trim_end_matches('/');
        let (url, list, key) = if p.id == "ollama" {
            (
                format!("{}/api/tags", base.trim_end_matches("/v1")),
                "models",
                "name",
            )
        } else {
            (format!("{base}/models"), "data", "id")
        };
        let Ok(resp) = ollama::auth(client.get(url), p)
            .send()
            .await
            .and_then(|r| r.error_for_status())
        else {
            continue;
        };
        let Ok(data) = resp.json::<Value>().await else {
            continue;
        };
        let Some(entries) = data[list].as_array() else {
            continue;
        };
        for entry in entries {
            if !entry["remote_host"].is_null() || !entry["remote_model"].is_null() {
                continue;
            }
            let Some(name) = entry[key]
                .as_str()
                .filter(|s| !s.is_empty() && !s.to_lowercase().contains(":cloud"))
            else {
                continue;
            };
            models.push(InstalledLocalModel {
                provider_id: p.id.clone(),
                name: name.into(),
                size_mb: entry["size"].as_u64().map(|n| n.div_ceil(1024 * 1024)),
                context_tokens: entry["context_length"]
                    .as_u64()
                    .and_then(|n| n.try_into().ok()),
            });
        }
    }
    models
}

pub fn probe_resources() -> ResourceSnapshot {
    probe_with_names(&[])
}
pub(super) fn probe_with_names(extra: &[String]) -> ResourceSnapshot {
    let mut s = ResourceSnapshot::default();
    #[cfg(windows)]
    let paths = ["nvidia-smi", r"C:\Windows\System32\nvidia-smi.exe"];
    #[cfg(not(windows))]
    let paths = ["nvidia-smi", "/usr/bin/nvidia-smi"];
    for path in paths {
        let mut cmd = Command::new(path);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000);
        }
        let Ok(out) = cmd
            .args([
                "--query-gpu=name,utilization.gpu,memory.used,memory.free,memory.total",
                "--format=csv,noheader,nounits",
            ])
            .output()
        else {
            continue;
        };
        if out.status.success() {
            parse_gpu(&mut s, &String::from_utf8_lossy(&out.stdout));
        }
        break;
    }
    #[cfg(any(target_os = "linux", windows))]
    {
        let before = system::cpu();
        system::scan(&mut s, extra);
        std::thread::sleep(Duration::from_millis(300));
        if let (Some((idle, total)), Some((i, t))) = (before, system::cpu()) {
            let elapsed = t.saturating_sub(total);
            if elapsed > 0 {
                s.cpu_util_pct =
                    Some((elapsed.saturating_sub(i.saturating_sub(idle)) * 100 / elapsed) as u32)
            }
        }
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    let _ = extra;
    s
}
fn parse_gpu(s: &mut ResourceSnapshot, csv: &str) {
    let fields: Vec<_> = csv
        .lines()
        .next()
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .collect();
    if let [name, util, used, free, total] = fields.as_slice() {
        s.gpu_name = Some(name.to_string());
        s.gpu_util_pct = util.parse().ok();
        s.vram_used_mb = used.parse().ok();
        s.vram_free_mb = free.parse().ok();
        s.vram_total_mb = total.parse().ok();
    }
}
#[cfg(any(target_os = "linux", windows))]
fn process(s: &mut ResourceSnapshot, extra: &[String], exe: &str) {
    let lower = exe.to_ascii_lowercase();
    let name = lower.trim_end_matches(".exe");
    for app in [
        "ComfyUI",
        "Blender",
        "UnrealEditor",
        "Unity",
        "Cyberpunk2077",
        "GTA5",
        "cs2",
        "FortniteClient-Win64-Shipping",
        "eldenring",
        "Overwatch",
        "VALORANT-Win64-Shipping",
    ]
    .into_iter()
    .chain(extra.iter().map(String::as_str))
    {
        if !name.is_empty()
            && name == app.to_ascii_lowercase().trim_end_matches(".exe")
            && !s.heavy_apps.iter().any(|a| a == app)
        {
            s.heavy_apps.push(app.into())
        }
    }
}

#[cfg(target_os = "linux")]
mod system {
    use super::*;
    pub fn cpu() -> Option<(u64, u64)> {
        let text = fs::read_to_string("/proc/stat").ok()?;
        let n = text
            .lines()
            .next()?
            .split_whitespace()
            .skip(1)
            .take(8)
            .map(str::parse::<u64>)
            .collect::<std::result::Result<Vec<_>, _>>()
            .ok()?;
        Some((n.get(3)? + n.get(4)?, n.iter().sum()))
    }
    pub fn scan(s: &mut ResourceSnapshot, extra: &[String]) {
        for line in fs::read_to_string("/proc/meminfo")
            .unwrap_or_default()
            .lines()
        {
            let mut parts = line.split_whitespace();
            let key = parts.next();
            let mb = parts
                .next()
                .and_then(|v| v.parse::<u64>().ok())
                .map(|n| n / 1024);
            match key {
                Some("MemAvailable:") => s.ram_free_mb = mb,
                Some("MemTotal:") => s.ram_total_mb = mb,
                _ => {}
            }
        }
        let Ok(entries) = fs::read_dir("/proc") else {
            return;
        };
        for e in entries
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().parse::<u32>().is_ok())
        {
            let dir = e.path();
            if let Ok(comm) = fs::read_to_string(dir.join("comm")) {
                process(s, extra, comm.trim())
            }
            if let Ok(bytes) = fs::read(dir.join("cmdline")) {
                let args = String::from_utf8_lossy(&bytes);
                let exe = args
                    .split('\0')
                    .next()
                    .unwrap_or_default()
                    .rsplit('/')
                    .next()
                    .unwrap_or_default();
                process(s, extra, exe);
                if exe.to_ascii_lowercase().starts_with("python")
                    && args.to_ascii_lowercase().contains("comfyui")
                {
                    process(s, extra, "ComfyUI")
                }
            }
        }
    }
}

#[cfg(windows)]
mod system {
    use super::*;
    use windows_sys::Win32::{
        Foundation::{CloseHandle, FILETIME, INVALID_HANDLE_VALUE},
        System::{
            Diagnostics::ToolHelp::*,
            SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX},
            Threading::{GetSystemTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
        },
    };
    fn python_runs_comfyui(pid: u32) -> bool {
        use windows_sys::{
            Wdk::System::Threading::{NtQueryInformationProcess, ProcessCommandLineInformation},
            Win32::Foundation::UNICODE_STRING,
        };
        // Room for the maximum Windows command line plus an aligned UNICODE_STRING.
        let mut buf = vec![0usize; 65536 / std::mem::size_of::<usize>() + 2];
        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if handle.is_null() {
                return false;
            }
            let status = NtQueryInformationProcess(
                handle,
                ProcessCommandLineInformation,
                buf.as_mut_ptr().cast(),
                std::mem::size_of_val(buf.as_slice()) as u32,
                std::ptr::null_mut(),
            );
            CloseHandle(handle);
            if status < 0 {
                return false;
            }
            let cmd = &*buf.as_ptr().cast::<UNICODE_STRING>();
            let range = buf.as_ptr_range();
            let start = cmd.Buffer as usize;
            if start < range.start as usize
                || start.saturating_add(cmd.Length as usize) > range.end as usize
                || !cmd.Buffer.is_aligned()
            {
                return false;
            }
            String::from_utf16_lossy(std::slice::from_raw_parts(
                cmd.Buffer,
                cmd.Length as usize / 2,
            ))
            .to_ascii_lowercase()
            .contains("comfyui")
        }
    }
    pub fn cpu() -> Option<(u64, u64)> {
        let ticks = |t: FILETIME| ((t.dwHighDateTime as u64) << 32) | t.dwLowDateTime as u64;
        unsafe {
            let mut idle = std::mem::zeroed();
            let mut kernel = std::mem::zeroed();
            let mut user = std::mem::zeroed();
            if GetSystemTimes(&mut idle, &mut kernel, &mut user) == 0 {
                return None;
            }
            Some((ticks(idle), ticks(kernel) + ticks(user)))
        }
    }
    pub fn scan(s: &mut ResourceSnapshot, extra: &[String]) {
        unsafe {
            let mut m: MEMORYSTATUSEX = std::mem::zeroed();
            m.dwLength = std::mem::size_of_val(&m) as u32;
            if GlobalMemoryStatusEx(&mut m) != 0 {
                s.ram_free_mb = Some(m.ullAvailPhys >> 20);
                s.ram_total_mb = Some(m.ullTotalPhys >> 20)
            }
            let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snapshot == INVALID_HANDLE_VALUE {
                return;
            }
            let mut entry: PROCESSENTRY32W = std::mem::zeroed();
            entry.dwSize = std::mem::size_of_val(&entry) as u32;
            let mut ok = Process32FirstW(snapshot, &mut entry);
            while ok != 0 {
                let len = entry
                    .szExeFile
                    .iter()
                    .position(|&x| x == 0)
                    .unwrap_or(entry.szExeFile.len());
                let exe = String::from_utf16_lossy(&entry.szExeFile[..len]);
                process(s, extra, &exe);
                if exe.to_ascii_lowercase().starts_with("python")
                    && python_runs_comfyui(entry.th32ProcessID)
                {
                    process(s, extra, "ComfyUI");
                }
                ok = Process32NextW(snapshot, &mut entry);
            }
            CloseHandle(snapshot);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn idle() -> ResourceSnapshot {
        let mut s = ResourceSnapshot {
            cpu_util_pct: Some(24),
            ram_free_mb: Some(8192),
            ..Default::default()
        };
        parse_gpu(&mut s, "NVIDIA GeForce RTX 3050, 18, 1126, 7066, 8192\n");
        s
    }
    fn models() -> Vec<InstalledLocalModel> {
        [
            ("local-coder:9b", Some(6349), Some(32000)),
            ("chat", Some(2000), Some(4000)),
            ("large", Some(8000), None),
        ]
        .into_iter()
        .map(|(name, size_mb, context_tokens)| InstalledLocalModel {
            provider_id: "ollama".into(),
            name: name.into(),
            size_mb,
            context_tokens,
        })
        .collect()
    }
    #[test]
    fn reuse_split_model_without_crediting_other_models() {
        let loaded = [LoadedModel {
            name: "local-coder:9b".into(),
            size: 6_926_672_849,
            size_vram: 5_794_556_801,
            context_length: Some(8192),
        }];
        let choose = |s: &ResourceSnapshot, models: &[InstalledLocalModel], min| {
            evaluate_loaded(
                s,
                &LocalSettings::default(),
                models,
                StepKind::Short,
                min,
                &loaded,
            )
            .selected_model
        };
        let mut s = idle();
        let mut models = models();
        assert_eq!(choose(&s, &models, 1000).unwrap().name, loaded[0].name);
        s.vram_free_mb = Some(770);
        assert!(choose(&s, &models, 1000).is_some());
        assert!(choose(&s, &models, 9000).is_none());
        models[0].provider_id = "lmstudio".into();
        assert!(choose(&s, &models, 1000).is_none());
    }

    #[test]
    fn gpu_fit_and_step_preferences() {
        let mut s = idle();
        let choose = |s: &ResourceSnapshot, kind, min| {
            evaluate_local_routing(s, &LocalSettings::default(), &models(), kind, min)
        };
        let d = choose(&s, StepKind::Code, 0);
        assert!(d.prefer_local && d.allow_local_fallback && d.reason.contains("local-coder:9b"));
        for kind in [StepKind::Short, StepKind::Summarize] {
            assert_eq!(choose(&s, kind, 0).selected_model.unwrap().name, "chat");
            assert_eq!(
                choose(&s, kind, 5000).selected_model.unwrap().name,
                "local-coder:9b"
            );
        }
        s.vram_free_mb = Some(2511);
        let d = choose(&s, StepKind::Code, 0);
        assert!(!d.prefer_local && d.allow_local_fallback && d.reason.contains("VRAM"));
        s.vram_free_mb = Some(2512);
        assert!(choose(&s, StepKind::Short, 0).prefer_local);
    }
    #[test]
    fn busy_and_policy_overrides() {
        let mut s = idle();
        let choose = |s: &ResourceSnapshot, policy| {
            evaluate_local_routing(
                s,
                &LocalSettings {
                    policy,
                    ..Default::default()
                },
                &models(),
                StepKind::Code,
                0,
            )
        };
        assert!(!choose(&s, LocalPolicy::Never).allow_local_fallback);
        s.gpu_util_pct = Some(25);
        assert!(choose(&s, LocalPolicy::Idle).prefer_local);
        s.gpu_util_pct = Some(85);
        let d = choose(&s, LocalPolicy::Idle);
        assert!(!d.prefer_local && !d.allow_local_fallback && d.reason.contains("85%"));
        s.gpu_util_pct = Some(0);
        s.heavy_apps.push("ComfyUI".into());
        let d = choose(&s, LocalPolicy::Idle);
        assert!(!d.prefer_local && !d.allow_local_fallback && d.reason.contains("ComfyUI"));
        let d = choose(&s, LocalPolicy::Always);
        assert!(d.prefer_local && d.allow_local_fallback);
    }
    #[test]
    fn cpu_only_and_unknown_size() {
        let mut s = ResourceSnapshot {
            ram_free_mb: Some(5120),
            ..Default::default()
        };
        let mut model = models().remove(0);
        model.size_mb = None;
        let choose = |s: &ResourceSnapshot| {
            evaluate_local_routing(
                s,
                &LocalSettings::default(),
                std::slice::from_ref(&model),
                StepKind::Code,
                0,
            )
        };
        assert!(choose(&s).prefer_local);
        s.cpu_util_pct = Some(61);
        let d = choose(&s);
        assert!(!d.prefer_local && d.allow_local_fallback);
        s.cpu_util_pct = Some(10);
        for free in [5119, 1024] {
            s.ram_free_mb = Some(free);
            let d = choose(&s);
            assert!(!d.prefer_local && d.allow_local_fallback && d.reason.contains("RAM"));
        }
    }
}
