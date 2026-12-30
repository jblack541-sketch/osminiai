use crate::adapters::browser::{
    default_ai_fast_blocked_urls, AI_FAST_BLOCKED_URLS, BLOCK_MEDIA_URLS,
};
use crate::error::{OsMiniError, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const SITE_PROFILES_FILE: &str = "site-profiles.json";

const TRACKER_MARKERS: &[&str] = &[
    "google-analytics.com",
    "googletagmanager.com",
    "googleadservices.com",
    "googlesyndication.com",
    "doubleclick.net",
    "facebook.net",
    "facebook.com/tr",
    "hotjar.com",
    "scorecardresearch.com",
    "adnxs.com",
    "adsrvr.org",
    "ads-twitter.com",
    "analytics.yahoo.com",
    "segment.io",
    "segment.com",
    "mixpanel.com",
    "amplitude.com",
    "newrelic.com",
    "nr-data.net",
    "sentry.io",
    "clarity.ms",
    "optimizely.com",
    "crazyegg.com",
    "mouseflow.com",
    "quantserve.com",
    "chartbeat.com",
    "parsely.com",
    "taboola.com",
    "outbrain.com",
    "criteo.com",
    "amazon-adsystem.com",
    "adservice.google.com",
];

const MEDIA_EXTS: &[&str] = &[
    ".mp3", ".wav", ".ogg", ".mp4", ".m4a", ".aac", ".flac", ".webm",
];
const FONT_EXTS: &[&str] = &[".woff", ".woff2", ".ttf", ".otf", ".eot"];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct SiteProfile {
    pub origin: String,
    #[serde(default)]
    pub webgl: bool,
    #[serde(default)]
    pub webgl2: bool,
    #[serde(default)]
    pub webgpu: bool,
    #[serde(default)]
    pub prefer_gpu: bool,
    #[serde(default)]
    pub prefer_ai_fast: bool,
    #[serde(default)]
    pub prefer_headless_shell: bool,
    #[serde(default)]
    pub media_requests: u32,
    #[serde(default)]
    pub font_requests: u32,
    #[serde(default)]
    pub tracker_requests: u32,
    #[serde(default)]
    pub last_duration_ms: u64,
    #[serde(default)]
    pub suggested_block_urls: Vec<String>,
    #[serde(default)]
    pub runs: u32,
    #[serde(default)]
    pub updated_at_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SiteProfileStore {
    #[serde(default)]
    pub profiles: BTreeMap<String, SiteProfile>,
}

#[derive(Debug, Clone, Default)]
pub struct PageTelemetry {
    pub webgl: bool,
    pub webgl2: bool,
    pub webgpu: bool,
    pub canvas_count: u32,
    pub resources: Vec<String>,
    pub duration_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AutoDecision {
    pub gpu: bool,
    pub ai_fast: bool,
    pub prefer_headless_shell: bool,
}

pub fn profiles_path(home: &Path) -> PathBuf {
    home.join(SITE_PROFILES_FILE)
}

pub fn load_profiles(home: &Path) -> SiteProfileStore {
    let path = profiles_path(home);
    let Ok(text) = std::fs::read_to_string(&path) else {
        return SiteProfileStore::default();
    };
    serde_json::from_str(&text).unwrap_or_default()
}

pub fn save_profiles(home: &Path, store: &SiteProfileStore) -> Result<()> {
    std::fs::create_dir_all(home)?;
    let path = profiles_path(home);
    let text = serde_json::to_string_pretty(store)?;
    std::fs::write(path, text)?;
    Ok(())
}

pub fn clear_profiles(home: &Path, origin: Option<&str>) -> Result<SiteProfileStore> {
    let mut store = load_profiles(home);
    if let Some(origin) = origin {
        store.profiles.remove(origin);
    } else {
        store.profiles.clear();
    }
    save_profiles(home, &store)?;
    Ok(store)
}

pub fn origin_from_url(url: &str) -> Option<String> {
    let url = url.trim();
    let (scheme, rest) = if let Some(rest) = url.strip_prefix("https://") {
        ("https", rest)
    } else if let Some(rest) = url.strip_prefix("http://") {
        ("http", rest)
    } else {
        return None;
    };
    let host = rest.split('/').next().unwrap_or(rest).trim();
    if host.is_empty() {
        return None;
    }
    Some(format!("{scheme}://{host}"))
}

pub fn auto_enabled(args: &Value) -> bool {
    if args.get("no_auto").and_then(|v| v.as_bool()) == Some(true) {
        return false;
    }
    match args.get("auto").and_then(|v| v.as_bool()) {
        Some(false) => false,
        _ => true,
    }
}

pub fn detect_hardware_gpu() -> bool {
    if matches!(
        std::env::var("OSMINIAI_NO_GPU").ok().as_deref(),
        Some("1") | Some("true") | Some("TRUE")
    ) {
        return false;
    }
    #[cfg(windows)]
    {
        windows_has_hardware_gpu()
    }
    #[cfg(not(windows))]
    {
        has_dri_render_nodes(Path::new("/dev/dri"))
    }
}

#[cfg(any(not(windows), test))]
pub(crate) fn has_dri_render_nodes(dri_dir: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(dri_dir) else {
        return false;
    };
    entries
        .flatten()
        .any(|entry| entry.file_name().to_string_lossy().starts_with("renderD"))
}

#[cfg(windows)]
fn windows_has_hardware_gpu() -> bool {
    #[repr(C)]
    struct DisplayDeviceW {
        cb: u32,
        device_name: [u16; 32],
        device_string: [u16; 128],
        state_flags: u32,
        device_id: [u16; 128],
        device_key: [u16; 128],
    }

    #[link(name = "user32")]
    extern "system" {
        fn EnumDisplayDevicesW(
            lp_device: *const u16,
            i_dev_num: u32,
            lp_display_device: *mut DisplayDeviceW,
            dw_flags: u32,
        ) -> i32;
    }

    const DISPLAY_DEVICE_MIRRORING_DRIVER: u32 = 0x0000_0008;
    let mut index = 0u32;
    loop {
        let mut dev: DisplayDeviceW = unsafe { std::mem::zeroed() };
        dev.cb = std::mem::size_of::<DisplayDeviceW>() as u32;
        let ok = unsafe { EnumDisplayDevicesW(std::ptr::null(), index, &mut dev, 0) };
        if ok == 0 {
            break;
        }
        index += 1;
        if (dev.state_flags & DISPLAY_DEVICE_MIRRORING_DRIVER) != 0 {
            continue;
        }
        let len = dev
            .device_string
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(dev.device_string.len());
        let name = String::from_utf16_lossy(&dev.device_string[..len]);
        let trimmed = name.trim();
        if trimmed.is_empty() {
            continue;
        }
        if !is_software_display_adapter(trimmed) {
            return true;
        }
    }
    false
}

#[cfg(any(windows, test))]
pub(crate) fn is_software_display_adapter(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    [
        "microsoft basic display",
        "microsoft basic render",
        "microsoft remote display",
        "rdpdd",
        "hyper-v video",
        "standard vga",
        "swiftshader",
    ]
    .iter()
    .any(|marker| lower.contains(marker))
}

pub fn decide_auto_launch(
    profile: Option<&SiteProfile>,
    windows: bool,
    hardware_gpu: bool,
    explicit_gpu: bool,
    explicit_ai_fast: bool,
) -> AutoDecision {
    if explicit_gpu {
        return AutoDecision {
            gpu: true,
            ai_fast: explicit_ai_fast,
            prefer_headless_shell: false,
        };
    }
    let Some(profile) = profile else {
        // On Windows with a real hardware GPU, start on D3D11 immediately instead
        // of burning the first shot on WARP and then restarting Chrome with an empty
        // GPU profile on shot 2 (or trapping kept tabs on WARP for the whole session).
        if windows && hardware_gpu && !explicit_ai_fast {
            return AutoDecision {
                gpu: true,
                ai_fast: false,
                prefer_headless_shell: false,
            };
        }
        return AutoDecision {
            gpu: false,
            ai_fast: explicit_ai_fast,
            prefer_headless_shell: explicit_ai_fast,
        };
    };
    let webgl_site = profile.webgl || profile.webgl2 || profile.webgpu || profile.prefer_gpu;
    if windows && hardware_gpu && webgl_site {
        return AutoDecision {
            gpu: true,
            ai_fast: explicit_ai_fast,
            prefer_headless_shell: false,
        };
    }
    if windows && hardware_gpu {
        // Keep using the warm D3D11 GPU pool on Windows for 2D sites too so we do not
        // kill/relaunch Chrome or lose faster GPU composited screenshots, while still
        // enabling ai_fast URL blocking and reduced motion.
        return AutoDecision {
            gpu: true,
            ai_fast: true,
            prefer_headless_shell: false,
        };
    }
    if explicit_ai_fast || profile.prefer_ai_fast || profile.prefer_headless_shell || !webgl_site {
        return AutoDecision {
            gpu: false,
            ai_fast: true,
            prefer_headless_shell: true,
        };
    }
    AutoDecision {
        gpu: false,
        ai_fast: false,
        prefer_headless_shell: false,
    }
}

pub fn should_collect_telemetry(home: &Path, url: &str, reused_live: bool) -> bool {
    if reused_live {
        return false;
    }
    let Some(origin) = origin_from_url(url) else {
        return false;
    };
    let store = load_profiles(home);
    match store.profiles.get(&origin) {
        Some(existing) if existing.runs >= 1 => false,
        _ => true,
    }
}

pub fn apply_auto_to_args(home: &Path, args: &Value, url: Option<&str>) -> Value {
    let mut next = args.clone();
    if !auto_enabled(args) {
        return next;
    }
    let Some(url) = url else {
        return next;
    };
    let Some(origin) = origin_from_url(url) else {
        return next;
    };
    let store = load_profiles(home);
    let profile = store.profiles.get(&origin);
    let explicit_gpu = args.get("gpu").and_then(|v| v.as_bool()) == Some(true);
    let explicit_ai_fast = args.get("ai_fast").and_then(|v| v.as_bool()) == Some(true);
    let explicit_swiftshader = args.get("swiftshader").and_then(|v| v.as_bool()) == Some(true);
    let decision = decide_auto_launch(
        profile,
        cfg!(windows),
        detect_hardware_gpu(),
        explicit_gpu,
        explicit_ai_fast,
    );
    if let Some(obj) = next.as_object_mut() {
        if decision.gpu && !explicit_gpu && !explicit_swiftshader {
            obj.insert("gpu".into(), Value::Bool(true));
        }
        if decision.ai_fast && !explicit_ai_fast && !explicit_gpu {
            obj.insert("ai_fast".into(), Value::Bool(true));
        }
        if let Some(profile) = profile {
            if !profile.suggested_block_urls.is_empty() {
                let mut urls = match obj.get("block_urls") {
                    Some(Value::Array(items)) => items
                        .iter()
                        .filter_map(|v| v.as_str().map(|s| s.to_string()))
                        .collect::<Vec<_>>(),
                    Some(Value::String(text)) => text
                        .split(|c: char| c == ',' || c.is_whitespace())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(|s| s.to_string())
                        .collect(),
                    _ => Vec::new(),
                };
                urls.extend(profile.suggested_block_urls.iter().cloned());
                urls.sort();
                urls.dedup();
                obj.insert(
                    "block_urls".into(),
                    Value::Array(urls.into_iter().map(Value::String).collect()),
                );
            }
        }
        obj.insert("auto".into(), Value::Bool(true));
        obj.insert("auto_origin".into(), Value::String(origin));
    }
    next
}

pub fn telemetry_script() -> &'static str {
    r#"(() => {
  const canvases = Array.from(document.querySelectorAll('canvas'));
  let webgl = false, webgl2 = false, webgpu = false;
  for (const canvas of canvases) {
    if (!webgl2) { try { if (canvas.getContext('webgl2')) webgl2 = true; } catch (e) {} }
    if (!webgl2 && !webgl) { try { if (canvas.getContext('webgl') || canvas.getContext('experimental-webgl')) webgl = true; } catch (e) {} }
    if (!webgl2 && !webgl && !webgpu) { try { if (canvas.getContext('webgpu')) webgpu = true; } catch (e) {} }
    if (webgl2 || webgl || webgpu) break;
  }
  const resources = [];
  try {
    for (const entry of performance.getEntriesByType('resource')) {
      if (entry && entry.name) resources.push(String(entry.name));
    }
  } catch (e) {}
  return {
    marker: 'osminiai-telemetry',
    webgl, webgl2, webgpu,
    canvasCount: canvases.length,
    resources
  };
})()"#
}

pub fn parse_telemetry(value: &Value, duration_ms: u64) -> Option<PageTelemetry> {
    let obj = value.as_object()?;
    if obj.get("marker").and_then(|v| v.as_str()) != Some("osminiai-telemetry")
        && obj.get("webgl").is_none()
    {
        return None;
    }
    let resources = obj
        .get("resources")
        .and_then(|v| v.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|v| v.as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default();
    Some(PageTelemetry {
        webgl: obj.get("webgl").and_then(|v| v.as_bool()).unwrap_or(false),
        webgl2: obj.get("webgl2").and_then(|v| v.as_bool()).unwrap_or(false),
        webgpu: obj.get("webgpu").and_then(|v| v.as_bool()).unwrap_or(false),
        canvas_count: obj.get("canvasCount").and_then(|v| v.as_u64()).unwrap_or(0) as u32,
        resources,
        duration_ms,
    })
}

pub fn classify_resource(url: &str) -> ResourceKind {
    let lower = url.to_ascii_lowercase();
    if TRACKER_MARKERS.iter().any(|marker| lower.contains(marker)) {
        return ResourceKind::Tracker;
    }
    if FONT_EXTS.iter().any(|ext| lower.contains(ext)) {
        return ResourceKind::Font;
    }
    if MEDIA_EXTS.iter().any(|ext| lower.contains(ext)) {
        return ResourceKind::Media;
    }
    ResourceKind::Other
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResourceKind {
    Media,
    Font,
    Tracker,
    Other,
}

pub fn suggested_blocks_from_telemetry(telemetry: &PageTelemetry) -> Vec<String> {
    let mut media = 0u32;
    let mut fonts = 0u32;
    let mut trackers = 0u32;
    for url in &telemetry.resources {
        match classify_resource(url) {
            ResourceKind::Media => media += 1,
            ResourceKind::Font => fonts += 1,
            ResourceKind::Tracker => trackers += 1,
            ResourceKind::Other => {}
        }
    }
    let mut out = Vec::new();
    if media > 0 || fonts > 0 {
        for ext in BLOCK_MEDIA_URLS {
            out.push((*ext).to_string());
            out.push(format!("*://*/*{ext}"));
        }
    }
    if trackers > 0 {
        out.extend(default_ai_fast_blocked_urls());
        let _ = AI_FAST_BLOCKED_URLS;
    }
    out.sort();
    out.dedup();
    out
}

pub fn record_run(
    home: &Path,
    url: &str,
    telemetry: &PageTelemetry,
    windows: bool,
    hardware_gpu: bool,
) -> Result<SiteProfile> {
    let origin = origin_from_url(url)
        .ok_or_else(|| OsMiniError::Invalid(format!("cannot record a site profile for '{url}'")))?;
    let mut store = load_profiles(home);
    let mut profile = store
        .profiles
        .get(&origin)
        .cloned()
        .unwrap_or_else(|| SiteProfile {
            origin: origin.clone(),
            ..SiteProfile::default()
        });
    profile.webgl = profile.webgl || telemetry.webgl;
    profile.webgl2 = profile.webgl2 || telemetry.webgl2;
    profile.webgpu = profile.webgpu || telemetry.webgpu;
    let mut media = 0u32;
    let mut fonts = 0u32;
    let mut trackers = 0u32;
    for resource in &telemetry.resources {
        match classify_resource(resource) {
            ResourceKind::Media => media += 1,
            ResourceKind::Font => fonts += 1,
            ResourceKind::Tracker => trackers += 1,
            ResourceKind::Other => {}
        }
    }
    profile.media_requests = profile.media_requests.saturating_add(media);
    profile.font_requests = profile.font_requests.saturating_add(fonts);
    profile.tracker_requests = profile.tracker_requests.saturating_add(trackers);
    profile.last_duration_ms = telemetry.duration_ms;
    profile.suggested_block_urls = suggested_blocks_from_telemetry(telemetry);
    if (profile.webgl || profile.webgl2 || profile.webgpu) && windows && hardware_gpu {
        profile.prefer_gpu = true;
        profile.prefer_ai_fast = false;
        profile.prefer_headless_shell = false;
    } else if !(profile.webgl || profile.webgl2 || profile.webgpu) {
        profile.prefer_gpu = false;
        profile.prefer_ai_fast = true;
        profile.prefer_headless_shell = true;
    }
    profile.runs = profile.runs.saturating_add(1);
    profile.updated_at_ms = now_ms();
    store.profiles.insert(origin, profile.clone());
    save_profiles(home, &store)?;
    Ok(profile)
}

pub fn profiles_json(store: &SiteProfileStore) -> Value {
    json!({
        "path": SITE_PROFILES_FILE,
        "count": store.profiles.len(),
        "profiles": store.profiles,
    })
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    #[test]
    fn dri_render_node_detection_requires_render_d_entry() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("no-dri");
        assert!(!has_dri_render_nodes(&missing));

        let empty = dir.path().join("empty-dri");
        std::fs::create_dir_all(&empty).unwrap();
        assert!(!has_dri_render_nodes(&empty));

        std::fs::write(empty.join("card0"), b"").unwrap();
        assert!(!has_dri_render_nodes(&empty));

        std::fs::write(empty.join("renderD128"), b"").unwrap();
        assert!(has_dri_render_nodes(&empty));
    }

    use super::*;
    use tempfile::tempdir;

    #[test]
    fn origin_keys_and_profile_round_trip() {
        assert_eq!(
            origin_from_url("http://127.0.0.1:8765/app?x=1").as_deref(),
            Some("http://127.0.0.1:8765")
        );
        assert_eq!(
            origin_from_url("https://example.com/path").as_deref(),
            Some("https://example.com")
        );
        assert!(origin_from_url("file:///tmp/page.html").is_none());

        let dir = tempdir().unwrap();
        let telemetry = PageTelemetry {
            webgl: false,
            resources: vec![
                "https://example.com/app.woff2".into(),
                "https://www.google-analytics.com/g/collect".into(),
            ],
            duration_ms: 420,
            ..PageTelemetry::default()
        };
        let saved = record_run(
            dir.path(),
            "https://example.com/docs",
            &telemetry,
            false,
            false,
        )
        .unwrap();
        assert!(saved.prefer_ai_fast);
        assert!(saved.prefer_headless_shell);
        assert!(!saved.prefer_gpu);
        assert!(saved.font_requests >= 1);
        assert!(saved.tracker_requests >= 1);
        assert!(saved
            .suggested_block_urls
            .iter()
            .any(|u| u.contains(".woff2")));
        assert!(saved
            .suggested_block_urls
            .iter()
            .any(|u| u.contains("google-analytics.com")));

        let loaded = load_profiles(dir.path());
        assert_eq!(loaded.profiles.len(), 1);
        assert!(profiles_path(dir.path()).ends_with("site-profiles.json"));
        let cleared = clear_profiles(dir.path(), Some("https://example.com")).unwrap();
        assert!(cleared.profiles.is_empty());
    }

    #[test]
    fn webgl_windows_gpu_and_2d_headless_shell_preference() {
        let webgl = SiteProfile {
            origin: "https://three.example".into(),
            webgl: true,
            prefer_gpu: true,
            ..SiteProfile::default()
        };
        let gpu = decide_auto_launch(Some(&webgl), true, true, false, false);
        assert!(gpu.gpu);
        assert!(!gpu.ai_fast);
        assert!(!gpu.prefer_headless_shell);

        let linux = decide_auto_launch(Some(&webgl), false, true, false, false);
        assert!(!linux.gpu);

        let plain = SiteProfile {
            origin: "https://example.com".into(),
            prefer_ai_fast: true,
            prefer_headless_shell: true,
            ..SiteProfile::default()
        };
        // On Windows with a hardware GPU, keep the warm D3D11 GPU pool even for 2D sites
        // while enabling ai_fast, avoiding a Chrome restart and keeping faster GPU screenshots.
        let fast_win_hw = decide_auto_launch(Some(&plain), true, true, false, false);
        assert!(fast_win_hw.gpu);
        assert!(fast_win_hw.ai_fast);
        assert!(!fast_win_hw.prefer_headless_shell);

        // On Windows without a hardware GPU (VM/CI) or on Linux, 2D sites use software + ai_fast.
        let fast_win_vm = decide_auto_launch(Some(&plain), true, false, false, false);
        assert!(!fast_win_vm.gpu);
        assert!(fast_win_vm.ai_fast);
        assert!(fast_win_vm.prefer_headless_shell);

        // First visit on Windows with hardware GPU enables GPU immediately (no WARP first-shot penalty).
        let first_win_hw = decide_auto_launch(None, true, true, false, false);
        assert!(first_win_hw.gpu);
        assert!(!first_win_hw.ai_fast);

        // First visit on Windows without hardware GPU stays on software WARP.
        let first_win_vm = decide_auto_launch(None, true, false, false, false);
        assert!(!first_win_vm.gpu);

        assert!(is_software_display_adapter("Microsoft Basic Display Adapter"));
        assert!(!is_software_display_adapter("NVIDIA GeForce RTX 3050"));

        let override_gpu = decide_auto_launch(Some(&plain), true, true, true, false);
        assert!(override_gpu.gpu);
        assert!(!override_gpu.ai_fast);

        // --ai-fast with --auto must still apply prefer_gpu on Windows WebGL sites.
        let ai_fast_webgl = decide_auto_launch(Some(&webgl), true, true, false, true);
        assert!(ai_fast_webgl.gpu);
        assert!(ai_fast_webgl.ai_fast);
        assert!(!ai_fast_webgl.prefer_headless_shell);

        // --ai-fast on a non-WebGL site without hardware GPU stays software + headless_shell.
        let ai_fast_plain = decide_auto_launch(Some(&plain), true, false, false, true);
        assert!(!ai_fast_plain.gpu);
        assert!(ai_fast_plain.ai_fast);
        assert!(ai_fast_plain.prefer_headless_shell);

        // --ai-fast with no saved profile yet keeps ai_fast + software.
        let ai_fast_none = decide_auto_launch(None, true, true, false, true);
        assert!(!ai_fast_none.gpu);
        assert!(ai_fast_none.ai_fast);
        assert!(ai_fast_none.prefer_headless_shell);
    }

    #[test]
    fn no_auto_and_explicit_flags_skip_learned_profile() {
        let dir = tempdir().unwrap();
        record_run(
            dir.path(),
            "https://example.com",
            &PageTelemetry {
                duration_ms: 10,
                ..PageTelemetry::default()
            },
            true,
            true,
        )
        .unwrap();
        let applied = apply_auto_to_args(
            dir.path(),
            &json!({"url": "https://example.com", "no_auto": true}),
            Some("https://example.com"),
        );
        assert_ne!(applied.get("ai_fast").and_then(|v| v.as_bool()), Some(true));

        let explicit = apply_auto_to_args(
            dir.path(),
            &json!({"url": "https://example.com", "gpu": true}),
            Some("https://example.com"),
        );
        assert_eq!(explicit.get("gpu").and_then(|v| v.as_bool()), Some(true));
        assert_ne!(
            explicit.get("ai_fast").and_then(|v| v.as_bool()),
            Some(true)
        );

        assert!(!auto_enabled(&json!({"auto": false})));
        assert!(!auto_enabled(&json!({"no_auto": true})));
        assert!(auto_enabled(&json!({})));
    }

    #[test]
    fn telemetry_script_and_parser_cover_webgl_probe() {
        let script = telemetry_script();
        assert!(script.contains("osminiai-telemetry"));
        assert!(script.contains("webgl2"));
        assert!(script.contains("webgpu"));
        let parsed = parse_telemetry(
            &json!({
                "marker": "osminiai-telemetry",
                "webgl": true,
                "webgl2": false,
                "webgpu": false,
                "canvasCount": 1,
                "resources": ["https://cdn.example/app.mp3"]
            }),
            99,
        )
        .unwrap();
        assert!(parsed.webgl);
        assert_eq!(parsed.duration_ms, 99);
        assert_eq!(
            classify_resource("https://cdn.example/app.mp3"),
            ResourceKind::Media
        );
        assert!(parse_telemetry(&json!("not-an-object"), 1).is_none());
    }

    #[test]
    fn telemetry_collection_skips_reused_live_tabs_and_known_origins() {
        let dir = tempdir().unwrap();
        assert!(should_collect_telemetry(
            dir.path(),
            "https://example.com/app",
            false
        ));
        assert!(!should_collect_telemetry(
            dir.path(),
            "https://example.com/app",
            true
        ));
        record_run(
            dir.path(),
            "https://example.com/app",
            &PageTelemetry {
                webgl2: true,
                duration_ms: 100,
                ..PageTelemetry::default()
            },
            true,
            true,
        )
        .unwrap();
        assert!(!should_collect_telemetry(
            dir.path(),
            "https://example.com/other",
            false
        ));
    }
}
