//! Cloud image and video generation providers with privacy, human approval, SSRF, and redaction invariants.
//!
//! Security & privacy invariants:
//! - Private jobs (`PrivacyLevel::Private` / `private: true`) and prompts containing obvious secrets
//!   or sensitive identifiers (API keys, private key headers, SSNs, or stored OSminiAI secrets) are
//!   hard-blocked and NEVER leave this PC.
//! - Free cloud tier (Cloudflare Workers AI Flux-1-Schnell, ONLY when `cloudflare_free_plan_confirmed`
//!   is explicitly enabled) is preferred before any paid provider.
//! - Every paid provider (including unconfirmed Cloudflare Workers AI and any provider with unknown
//!   pricing) is gated behind OSminiAI's human `ApprovalGate` (`/api/approvals/{id}/decide`) with
//!   deterministic SHA-256 request binding and single-use consumption. Agents CANNOT self-approve.
//! - API keys are stored ONLY in OSminiAI's private secret store (`crate::secrets::Store`, target
//!   `"cloud_media"`) — NEVER in `local_models.json` (`LocalModelsPrefs`), NEVER logged, NEVER
//!   returned in API responses, and redacted from all error strings.
//! - Outbound URLs and remote media downloads enforce HTTPS (except explicit test-only loopback),
//!   DNS IP filtering against loopback/private/link-local/CGNAT/ULA/multicast/unspecified and
//!   IPv4-mapped IPv6 ranges, IP-pinned `reqwest::Client::resolve`, no automatic redirects,
//!   streaming byte caps (50 MB image / 200 MB video), and magic-byte validation.

use crate::approvals::{ApprovalGate, ApprovalState, BoundApprovalCheck};
use crate::dashboard::DashboardState;
use crate::local_models::{
    load_prefs, save_prefs, LocalModelsPrefs, MediaGenerateRequest, MediaJobRegistry,
    ModelCategory, PrivacyLevel,
};
use axum::http::StatusCode;
use base64::Engine as _;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

pub const FREE_VIDEO_NOTE: &str = "No major cloud provider currently offers a reliable no-card free video generation API (late 2026); cloud video requires paid-cloud approval or a local ComfyUI video model.";
pub const MODAL_GPU_NOTE: &str = "OSminiAI also supports optional on-demand paid Modal GPU jobs (see src/modal_jobs.rs) behind explicit approval.";
pub const CLOUDFLARE_UNCONFIRMED_PRICING_NOTE: &str = "Free up to 10,000 Neurons/day on Workers Free; Workers Paid bills $0.011 / 1,000 Neurons beyond that. Confirm you are on Workers Free in settings to use without approval.";

const CLOUD_MEDIA_SECRET_TARGET: &str = "cloud_media";

const CLOUDFLARE_DEFAULT_BASE: &str = "https://api.cloudflare.com";
const CLOUDFLARE_DEFAULT_MODEL: &str = "@cf/black-forest-labs/flux-1-schnell";

const XAI_DEFAULT_BASE: &str = "https://api.x.ai";
const XAI_DEFAULT_IMAGE_MODEL: &str = "grok-imagine-image-2.0";
const XAI_DEFAULT_VIDEO_MODEL: &str = "grok-imagine-video-1.5-lite";
const XAI_IMAGE_COST_USD: f64 = 0.04;
const XAI_VIDEO_COST_PER_SEC_USD: f64 = 0.02; // $0.02/sec at 480p -> $0.10 for 5s

const FAL_DEFAULT_BASE: &str = "https://queue.fal.run";
const FAL_DEFAULT_VIDEO_MODEL: &str = "fal-ai/wan/v2.2-5b/text-to-video";
const FAL_VIDEO_FLAT_COST_USD: f64 = 0.15; // $0.15 flat per video

const OPENROUTER_DEFAULT_BASE: &str = "https://openrouter.ai";
const OPENROUTER_DEFAULT_MODEL: &str = "black-forest-labs/flux-3-1-image";
const OPENROUTER_IMAGE_COST_USD: f64 = 0.0225; // $0.0225 exact for high_1k

const GEMINI_DEFAULT_BASE: &str = "https://generativelanguage.googleapis.com";
const GEMINI_DEFAULT_MODEL: &str = "gemini-nano-banana-2.1";
const GEMINI_IMAGE_COST_USD: f64 = 0.08; // conservative upper estimate for 1K
const GEMINI_API_REVISION: &str = "2026-05-20";

pub const CLOUD_IMAGE_MIN_DIM: u32 = 256;
pub const CLOUD_IMAGE_MAX_DIM: u32 = 1024;
pub const CLOUD_IMAGE_DEFAULT_DIM: u32 = 1024;

pub const CLOUD_VIDEO_MIN_DURATION_SECS: u32 = 1;
pub const CLOUD_VIDEO_MAX_DURATION_SECS: u32 = 10;
pub const CLOUD_VIDEO_DEFAULT_DURATION_SECS: u32 = 5;

pub const MAX_IMAGE_BYTES: usize = 50 * 1024 * 1024; // 50 MB
pub const MAX_VIDEO_BYTES: usize = 200 * 1024 * 1024; // 200 MB
pub const IMAGE_TIMEOUT: Duration = Duration::from_secs(120);
pub const VIDEO_TIMEOUT: Duration = Duration::from_secs(300);

/// Non-secret cloud media configuration stored in `local_models.json`.
/// API keys are NEVER stored here; they live exclusively in `crate::secrets::Store`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CloudMediaConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cloudflare_account_id: Option<String>,
    #[serde(default)]
    pub cloudflare_free_plan_confirmed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub openrouter_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gemini_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub openai_compatible_base_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub openai_compatible_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preferred_image_provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preferred_video_provider: Option<String>,
}

impl CloudMediaConfig {
    pub fn is_empty(&self) -> bool {
        self.cloudflare_account_id.is_none()
            && !self.cloudflare_free_plan_confirmed
            && self.openrouter_model.is_none()
            && self.gemini_model.is_none()
            && self.openai_compatible_base_url.is_none()
            && self.openai_compatible_model.is_none()
            && self.preferred_image_provider.is_none()
            && self.preferred_video_provider.is_none()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CloudMediaProviderInfo {
    pub id: String,
    pub name: String,
    pub categories: Vec<String>,
    pub free_tier: bool,
    pub configured: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_image_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_video_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimated_image_cost_usd: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimated_video_cost_usd: Option<f64>,
    pub pricing_note: String,
    pub docs_urls: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CloudMediaProvidersResponse {
    pub providers: Vec<CloudMediaProviderInfo>,
    pub free_video_available: bool,
    pub free_video_note: String,
    pub modal_gpu_note: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct CloudMediaConfigUpdate {
    pub cloudflare_account_id: Option<String>,
    pub cloudflare_api_token: Option<String>,
    pub cloudflare_free_plan_confirmed: Option<bool>,
    pub xai_api_key: Option<String>,
    #[serde(alias = "fal_key")]
    pub fal_api_key: Option<String>,
    pub openrouter_api_key: Option<String>,
    pub openrouter_model: Option<String>,
    pub gemini_api_key: Option<String>,
    pub gemini_model: Option<String>,
    pub openai_compatible_base_url: Option<String>,
    pub openai_compatible_api_key: Option<String>,
    pub openai_compatible_model: Option<String>,
    pub preferred_image_provider: Option<String>,
    pub preferred_video_provider: Option<String>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct CloudAvailability {
    pub free: bool,
    pub paid: bool,
}

impl CloudAvailability {
    pub fn any(self) -> bool {
        self.free || self.paid
    }
}

/// Optional endpoint overrides used strictly by tests to route provider calls to local mock servers.
#[derive(Debug, Clone, Default)]
pub(crate) struct CloudMediaTestOptions {
    pub cloudflare_base: Option<String>,
    pub xai_base: Option<String>,
    pub fal_base: Option<String>,
    pub openrouter_base: Option<String>,
    pub gemini_base: Option<String>,
    pub allow_loopback_for_test: bool,
    pub video_poll_interval: Option<Duration>,
    /// When `false` (default in tests), never reads host `~/.env`, `C:\AI\osminiai-free-stack\.env`,
    /// or process env vars; only reads OSminiAI's secret store and `<home>/free-ai-stack/.env`.
    pub allow_ambient_sources: bool,
}

// ---------------------------------------------------------------------------
// Clamping & deterministic request binding
// ---------------------------------------------------------------------------

pub fn clamp_cloud_image_dim(dim: Option<u32>) -> u32 {
    dim.unwrap_or(CLOUD_IMAGE_DEFAULT_DIM)
        .clamp(CLOUD_IMAGE_MIN_DIM, CLOUD_IMAGE_MAX_DIM)
}

pub fn clamp_cloud_video_duration_secs(secs: Option<u32>) -> u32 {
    secs.unwrap_or(CLOUD_VIDEO_DEFAULT_DURATION_SECS)
        .clamp(CLOUD_VIDEO_MIN_DURATION_SECS, CLOUD_VIDEO_MAX_DURATION_SECS)
}

fn image_aspect_ratio(width: u32, height: u32) -> &'static str {
    if width == 0 || height == 0 || width == height {
        return "1:1";
    }
    let ratio = width as f64 / height as f64;
    let candidates: [(&str, f64); 5] = [
        ("1:1", 1.0),
        ("16:9", 16.0 / 9.0),
        ("9:16", 9.0 / 16.0),
        ("4:3", 4.0 / 3.0),
        ("3:4", 3.0 / 4.0),
    ];
    candidates
        .into_iter()
        .min_by(|a, b| {
            let da = (ratio / a.1).ln().abs();
            let db = (ratio / b.1).ln().abs();
            da.partial_cmp(&db).unwrap_or(std::cmp::Ordering::Equal)
        })
        .map(|(label, _)| label)
        .unwrap_or("1:1")
}

fn video_aspect_ratio(width: Option<u32>, height: Option<u32>) -> &'static str {
    let (Some(w), Some(h)) = (width, height) else {
        return "16:9";
    };
    if w == 0 || h == 0 {
        return "16:9";
    }
    if w == h {
        return "1:1";
    }
    let ratio = w as f64 / h as f64;
    let candidates: [(&str, f64); 3] = [
        ("16:9", 16.0 / 9.0),
        ("9:16", 9.0 / 16.0),
        ("1:1", 1.0),
    ];
    candidates
        .into_iter()
        .min_by(|a, b| {
            let da = (ratio / a.1).ln().abs();
            let db = (ratio / b.1).ln().abs();
            da.partial_cmp(&db).unwrap_or(std::cmp::Ordering::Equal)
        })
        .map(|(label, _)| label)
        .unwrap_or("16:9")
}

fn format_usd(amount: f64) -> String {
    if ((amount * 100.0) - (amount * 100.0).round()).abs() > 1e-6 {
        format!("${amount:.4}")
    } else {
        format!("${amount:.2}")
    }
}

pub(crate) fn paid_cloud_media_binding_key(
    provider: &str,
    model: &str,
    category: ModelCategory,
    prompt: &str,
    clamped_width: u32,
    clamped_height: u32,
    clamped_duration_secs: u32,
    estimated_cost_usd: Option<f64>,
) -> String {
    let cost_units_or_unknown = match estimated_cost_usd {
        Some(usd) => format!("{}", (usd * 10_000.0).round() as u64),
        None => "unknown".to_string(),
    };
    let mut hasher = Sha256::new();
    hasher.update(provider.as_bytes());
    hasher.update(b"\0");
    hasher.update(model.as_bytes());
    hasher.update(b"\0");
    hasher.update(category.as_str().as_bytes());
    hasher.update(b"\0");
    hasher.update(prompt.trim().as_bytes());
    hasher.update(b"\0");
    hasher.update(clamped_width.to_string().as_bytes());
    hasher.update(b"\0");
    hasher.update(clamped_height.to_string().as_bytes());
    hasher.update(b"\0");
    hasher.update(clamped_duration_secs.to_string().as_bytes());
    hasher.update(b"\0");
    hasher.update(cost_units_or_unknown.as_bytes());
    hex::encode(hasher.finalize())
}

/// Pending paid cloud media job stored in memory keyed by `approval_id` so that when
/// a human approves it via `POST /api/approvals/{id}/decide`, OSminiAI automatically
/// runs the job once and attaches the result to `agent_id`'s chat history.
#[derive(Clone)]
pub struct PendingPaidMediaJob {
    pub req: MediaGenerateRequest,
    pub workspace: PathBuf,
    pub agent_id: Option<String>,
    pub session: Option<String>,
    pub binding_key: String,
    pub(crate) test_opts: Option<CloudMediaTestOptions>,
}

static PENDING_PAID_MEDIA_JOBS: LazyLock<Mutex<HashMap<String, PendingPaidMediaJob>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn store_pending_paid_media_job(approval_id: String, job: PendingPaidMediaJob) {
    let mut map = PENDING_PAID_MEDIA_JOBS.lock();
    if map.len() >= 100 {
        if let Some(first_key) = map.keys().next().cloned() {
            map.remove(&first_key);
        }
    }
    map.insert(approval_id, job);
}

pub fn discard_pending_paid_media_job(approval_id: &str) {
    PENDING_PAID_MEDIA_JOBS.lock().remove(approval_id);
}

/// Automatically execute a pending paid cloud media job after human approval in
/// `POST /api/approvals/{id}/decide`. Consumes the single-use approval and the
/// in-memory pending entry so the job runs at most once, and attaches the finished
/// output file (or error) to `agent_id`'s chat history when present.
pub async fn resume_approved_paid_media_job(
    state: &DashboardState,
    approval_id: &str,
) -> Result<Value, String> {
    let Some(pending) = PENDING_PAID_MEDIA_JOBS.lock().remove(approval_id) else {
        return Err(format!(
            "No pending paid cloud media job found for approval {approval_id}."
        ));
    };
    if state.kernel.approvals().decision_for(approval_id) != Some(ApprovalState::Allowed) {
        return Err(format!(
            "Paid cloud media approval {approval_id} is not allowed."
        ));
    }
    let home = state.kernel.config().home.clone();
    let prefs = load_prefs(&home);
    let opts = pending.test_opts.unwrap_or(CloudMediaTestOptions {
        allow_ambient_sources: !cfg!(test),
        ..Default::default()
    });
    let mut req = pending.req;
    if req.agent_id.is_none() {
        req.agent_id = pending.agent_id;
    }
    if req.session.is_none() {
        req.session = pending.session;
    }
    let (_status, body) = execute_cloud_media_with(
        &home,
        &state.kernel.approvals(),
        &prefs,
        &req,
        PrivacyLevel::Public,
        pending.workspace,
        crate::local_models::shared_media_registry(),
        true,
        opts,
    )
    .await;
    Ok(body)
}

// ---------------------------------------------------------------------------
// Sensitive prompt check (privacy guard even for non-private agents)
// ---------------------------------------------------------------------------

/// Lightweight privacy check that detects obvious secrets or sensitive identifiers
/// (API keys, private keys, SSNs) in media prompts so they are never sent to cloud providers.
pub fn prompt_contains_sensitive_data(prompt: &str) -> Option<&'static str> {
    let lower = prompt.to_ascii_lowercase();
    if lower.contains("begin private key")
        || lower.contains("begin rsa private key")
        || lower.contains("begin openssh private key")
        || lower.contains("begin ec private key")
        || lower.contains("begin pgp private key")
    {
        return Some("private key block");
    }

    // Check token prefixes with sufficient trailing token characters so ordinary words don't trip.
    let token_prefixes: &[(&str, usize, &str)] = &[
        ("sk-", 16, "API key (sk-...)"),
        ("sk_live_", 12, "API key (sk_live_...)"),
        ("sk_test_", 12, "API key (sk_test_...)"),
        ("ghp_", 16, "GitHub personal access token"),
        ("gho_", 16, "GitHub OAuth token"),
        ("ghu_", 16, "GitHub user token"),
        ("ghs_", 16, "GitHub server token"),
        ("ghr_", 16, "GitHub refresh token"),
        ("github_pat_", 16, "GitHub personal access token"),
        ("AIza", 20, "Google API key"),
        ("xai-", 16, "xAI API key"),
        ("xoxb-", 16, "Slack token"),
        ("xoxp-", 16, "Slack token"),
        ("AKIA", 16, "AWS access key"),
    ];

    for &(prefix, min_tail, label) in token_prefixes {
        let mut search = prompt;
        while let Some(pos) = search.find(prefix) {
            let preceded_by_token = pos > 0
                && search.as_bytes()[pos - 1]
                    .is_ascii_alphanumeric();
            let after = &search[pos + prefix.len()..];
            let tail_len = after
                .bytes()
                .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
                .count();
            if !preceded_by_token && tail_len >= min_tail {
                return Some(label);
            }
            search = &search[pos + prefix.len()..];
        }
    }

    // US SSN pattern: DDD-DD-DDDD bounded by non-digits.
    let bytes = prompt.as_bytes();
    if bytes.len() >= 11 {
        for i in 0..=bytes.len() - 11 {
            let left_ok = i == 0 || !bytes[i - 1].is_ascii_digit();
            let right_ok = i + 11 == bytes.len() || !bytes[i + 11].is_ascii_digit();
            if left_ok
                && right_ok
                && bytes[i].is_ascii_digit()
                && bytes[i + 1].is_ascii_digit()
                && bytes[i + 2].is_ascii_digit()
                && bytes[i + 3] == b'-'
                && bytes[i + 4].is_ascii_digit()
                && bytes[i + 5].is_ascii_digit()
                && bytes[i + 6] == b'-'
                && bytes[i + 7].is_ascii_digit()
                && bytes[i + 8].is_ascii_digit()
                && bytes[i + 9].is_ascii_digit()
                && bytes[i + 10].is_ascii_digit()
            {
                return Some("Social Security Number");
            }
        }
    }

    None
}

/// Also block if any secret saved in OSminiAI's secret store literally appears in the prompt.
pub fn prompt_contains_stored_secret(home: &Path, prompt: &str) -> bool {
    let Ok(store) = crate::secrets::Store::load(home) else {
        return false;
    };
    store.text(prompt) != prompt
}

// ---------------------------------------------------------------------------
// Secret storage (crate::secrets::Store) & redaction
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct ResolvedSecret {
    value: String,
    source: &'static str,
}

fn clean_opt(opt: Option<&str>) -> Option<String> {
    opt.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

fn secret_entry_name(env_key: &str) -> String {
    format!("cloud_media_{}", env_key.to_ascii_lowercase())
}

pub(crate) fn save_cloud_media_secret(
    home: &Path,
    env_key: &str,
    value: Option<&str>,
) -> Result<(), String> {
    std::fs::create_dir_all(home)
        .map_err(|e| format!("Could not prepare OSminiAI home folder: {e}"))?;
    let name = secret_entry_name(env_key);
    let setting = clean_opt(value).map(|val| {
        (
            "env".to_string(),
            CLOUD_MEDIA_SECRET_TARGET.to_string(),
            env_key.to_string(),
            val,
        )
    });
    crate::secrets::update(home, name, setting)
        .map(|_| ())
        .map_err(|e| format!("Could not update secret store for {env_key}: {e}"))
}

pub(crate) fn load_cloud_media_secret(home: &Path, env_key: &str) -> Option<String> {
    let store = crate::secrets::Store::load(home).ok()?;
    let found = store
        .bindings("env", CLOUD_MEDIA_SECRET_TARGET)
        .find(|(k, _)| *k == env_key)
        .map(|(_, v)| v.to_string())
        .filter(|v| !v.trim().is_empty());
    found
}

fn parse_dotenv_key(text: &str, key: &str) -> Option<String> {
    text.trim_start_matches('\u{feff}')
        .lines()
        .rev()
        .find_map(|line| {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                return None;
            }
            let (name, raw_val) = trimmed.split_once('=')?;
            let name = name.trim();
            let name = name.strip_prefix("export ").unwrap_or(name).trim();
            if name != key {
                return None;
            }
            let val = strip_dotenv_value(raw_val);
            if val.is_empty() {
                None
            } else {
                Some(val)
            }
        })
}

fn strip_dotenv_value(raw: &str) -> String {
    let s = raw.trim();
    if let Some(rest) = s.strip_prefix('"') {
        if let Some(end) = rest.find('"') {
            return rest[..end].trim().to_string();
        }
    } else if let Some(rest) = s.strip_prefix('\'') {
        if let Some(end) = rest.find('\'') {
            return rest[..end].trim().to_string();
        }
    }
    s.split('#')
        .next()
        .unwrap_or_default()
        .trim()
        .trim_matches(['\'', '"'])
        .trim()
        .to_string()
}

fn lookup_free_ai_stack_env(
    home: &Path,
    key: &str,
    allow_ambient_sources: bool,
) -> Option<String> {
    // Always check `<home>/free-ai-stack/.env` (isolated to OSminiAI's home).
    let home_stack_env = home.join("free-ai-stack").join(".env");
    if home_stack_env.is_file() {
        if let Ok(text) = std::fs::read_to_string(&home_stack_env) {
            if let Some(v) = parse_dotenv_key(&text, key) {
                return Some(v);
            }
        }
    }

    if !allow_ambient_sources {
        return None;
    }

    let dirs: Vec<PathBuf> = crate::bots::stack::directories(home).collect();
    if let Some(validated) = crate::bots::stack::discover_dir(dirs.iter().cloned()) {
        if let Ok(text) = std::fs::read_to_string(validated.join(".env")) {
            if let Some(v) = parse_dotenv_key(&text, key) {
                return Some(v);
            }
        }
    }
    for dir in dirs {
        let env_path = dir.join(".env");
        if env_path.is_file() {
            if let Ok(text) = std::fs::read_to_string(&env_path) {
                if let Some(v) = parse_dotenv_key(&text, key) {
                    return Some(v);
                }
            }
        }
    }
    None
}

/// Lookup a provider secret stored ONLY in OSminiAI's secret store (never reads `.env` or process env).
/// Used for Cloudflare (`CLOUDFLARE_API_TOKEN`), fal (`FAL_KEY`), and OpenAI-compatible keys.
fn lookup_secret_store_only(home: &Path, env_key: &str) -> Option<ResolvedSecret> {
    load_cloud_media_secret(home, env_key).map(|value| ResolvedSecret {
        value,
        source: "secret_store",
    })
}

/// Lookup a provider secret from OSminiAI's secret store first, then `<home>/free-ai-stack/.env`,
/// and (ONLY when `allow_ambient_sources == true`) host stack `.env` or process env vars.
fn lookup_secret_with_stack_reuse(
    home: &Path,
    env_key: &str,
    allow_ambient_sources: bool,
) -> Option<ResolvedSecret> {
    if let Some(s) = lookup_secret_store_only(home, env_key) {
        return Some(s);
    }
    if let Some(v) = lookup_free_ai_stack_env(home, env_key, allow_ambient_sources) {
        return Some(ResolvedSecret {
            value: v,
            source: "free_ai_stack_env",
        });
    }
    if allow_ambient_sources {
        if let Ok(v) = std::env::var(env_key) {
            let trimmed = v.trim();
            if !trimmed.is_empty() {
                return Some(ResolvedSecret {
                    value: trimmed.to_string(),
                    source: "env",
                });
            }
        }
    }
    None
}

pub(crate) fn redact_secrets(input: &str, secrets: &[&str]) -> String {
    let mut out = input.to_string();
    for secret in secrets {
        let trimmed = secret.trim();
        if trimmed.len() >= 4 {
            out = out.replace(trimmed, "[REDACTED]");
        }
    }
    // Scrub Bearer and Key authorization tokens if any upstream error echoed headers.
    for prefix in ["bearer ", "key "] {
        let lower = out.to_ascii_lowercase();
        if let Some(pos) = lower.find(prefix) {
            let start = pos + prefix.len();
            let end = out[start..]
                .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ',' | '}'))
                .map(|i| start + i)
                .unwrap_or(out.len());
            if end > start {
                out.replace_range(start..end, "[REDACTED]");
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Providers catalog
// ---------------------------------------------------------------------------

pub fn cloud_media_providers(home: &Path, prefs: &LocalModelsPrefs) -> Vec<CloudMediaProviderInfo> {
    cloud_media_providers_with(home, prefs, !cfg!(test))
}

pub(crate) fn cloud_media_providers_with(
    home: &Path,
    prefs: &LocalModelsPrefs,
    allow_ambient_sources: bool,
) -> Vec<CloudMediaProviderInfo> {
    let cfg = &prefs.cloud_media;

    // Cloudflare NEVER reads ambient CLOUDFLARE_API_TOKEN or CLOUDFLARE_ACCOUNT_ID env vars.
    let cf_account = clean_opt(cfg.cloudflare_account_id.as_deref());
    let cf_token = lookup_secret_store_only(home, "CLOUDFLARE_API_TOKEN");
    let cf_configured = cf_account.is_some() && cf_token.is_some();
    let cf_source = cf_token.as_ref().map(|s| s.source.to_string());
    let cf_free = cfg.cloudflare_free_plan_confirmed;
    let cf_pricing_note = if cf_free {
        "Free tier confirmed: up to 10,000 Neurons/day on Workers Free (hard-stops at limit). Uses Cloudflare credentials saved in OSminiAI settings.".to_string()
    } else {
        CLOUDFLARE_UNCONFIRMED_PRICING_NOTE.to_string()
    };

    let xai_key = lookup_secret_with_stack_reuse(home, "XAI_API_KEY", allow_ambient_sources);
    // fal.ai uses FAL_KEY from secret store ONLY (no ambient env fallback).
    let fal_key = lookup_secret_store_only(home, "FAL_KEY");
    let or_key = lookup_secret_with_stack_reuse(home, "OPENROUTER_API_KEY", allow_ambient_sources);
    let gemini_key = lookup_secret_with_stack_reuse(home, "GEMINI_API_KEY", allow_ambient_sources);

    let oai_base = clean_opt(cfg.openai_compatible_base_url.as_deref());
    let oai_key = lookup_secret_store_only(home, "OPENAI_COMPATIBLE_API_KEY");
    let oai_model = clean_opt(cfg.openai_compatible_model.as_deref());
    let oai_configured = oai_base.is_some() && oai_key.is_some() && oai_model.is_some();

    let or_model = clean_opt(cfg.openrouter_model.as_deref())
        .unwrap_or_else(|| OPENROUTER_DEFAULT_MODEL.to_string());
    let gem_model = clean_opt(cfg.gemini_model.as_deref())
        .unwrap_or_else(|| GEMINI_DEFAULT_MODEL.to_string());

    vec![
        CloudMediaProviderInfo {
            id: "cloudflare_workers_ai".to_string(),
            name: "Cloudflare Workers AI".to_string(),
            categories: vec!["image".to_string()],
            free_tier: cf_free,
            configured: cf_configured,
            key_source: if cf_configured { cf_source } else { None },
            default_image_model: Some(CLOUDFLARE_DEFAULT_MODEL.to_string()),
            default_video_model: None,
            estimated_image_cost_usd: if cf_free { Some(0.0) } else { None },
            estimated_video_cost_usd: None,
            pricing_note: cf_pricing_note,
            docs_urls: vec![
                "https://developers.cloudflare.com/workers-ai/platform/pricing/".to_string(),
                "https://developers.cloudflare.com/workers-ai/models/flux-1-schnell/".to_string(),
            ],
        },
        CloudMediaProviderInfo {
            id: "xai".to_string(),
            name: "xAI (Grok Imagine)".to_string(),
            categories: vec!["image".to_string(), "video".to_string()],
            free_tier: false,
            configured: xai_key.is_some(),
            key_source: xai_key.map(|s| s.source.to_string()),
            default_image_model: Some(XAI_DEFAULT_IMAGE_MODEL.to_string()),
            default_video_model: Some(XAI_DEFAULT_VIDEO_MODEL.to_string()),
            estimated_image_cost_usd: Some(XAI_IMAGE_COST_USD),
            estimated_video_cost_usd: Some(
                XAI_VIDEO_COST_PER_SEC_USD * CLOUD_VIDEO_DEFAULT_DURATION_SECS as f64,
            ),
            pricing_note: "Paid behind human approval: ~$0.04/image (grok-imagine-image-2.0) and ~$0.02/sec at 480p (~$0.10 for 5s, grok-imagine-video-1.5-lite).".to_string(),
            docs_urls: vec![
                "https://docs.x.ai/developers/model-capabilities/video".to_string(),
            ],
        },
        CloudMediaProviderInfo {
            id: "fal".to_string(),
            name: "fal.ai (Wan 2.2 Video)".to_string(),
            categories: vec!["video".to_string()],
            free_tier: false,
            configured: fal_key.is_some(),
            key_source: fal_key.map(|s| s.source.to_string()),
            default_image_model: None,
            default_video_model: Some(FAL_DEFAULT_VIDEO_MODEL.to_string()),
            estimated_image_cost_usd: None,
            estimated_video_cost_usd: Some(FAL_VIDEO_FLAT_COST_USD),
            pricing_note: "Paid behind human approval: $0.15 flat per video (fal-ai/wan/v2.2-5b/text-to-video). Requires FAL_KEY saved in OSminiAI settings.".to_string(),
            docs_urls: vec![
                "https://fal.ai/models/fal-ai/wan/v2.2-5b/text-to-video/llms.txt".to_string(),
                "https://docs.fal.ai/model-apis/model-endpoints/queue".to_string(),
            ],
        },
        CloudMediaProviderInfo {
            id: "openrouter".to_string(),
            name: "OpenRouter Image".to_string(),
            categories: vec!["image".to_string()],
            free_tier: false,
            configured: or_key.is_some(),
            key_source: or_key.map(|s| s.source.to_string()),
            default_image_model: Some(or_model),
            default_video_model: None,
            estimated_image_cost_usd: Some(OPENROUTER_IMAGE_COST_USD),
            estimated_video_cost_usd: None,
            pricing_note: "Paid behind human approval: $0.0225/image (high_1k, black-forest-labs/flux-3-1-image) via /api/v1/images/generations. Reuses OPENROUTER_API_KEY from Free AI Stack .env if present.".to_string(),
            docs_urls: vec![
                "https://openrouter.ai/docs/features/multimodal/image-generation".to_string(),
            ],
        },
        CloudMediaProviderInfo {
            id: "gemini".to_string(),
            name: "Google Gemini Image".to_string(),
            categories: vec!["image".to_string()],
            free_tier: false,
            configured: gemini_key.is_some(),
            key_source: gemini_key.map(|s| s.source.to_string()),
            default_image_model: Some(gem_model),
            default_video_model: None,
            estimated_image_cost_usd: Some(GEMINI_IMAGE_COST_USD),
            estimated_video_cost_usd: None,
            pricing_note: "Paid behind human approval (conservative upper estimate $0.08/image for 1K, gemini-nano-banana-2.1). Reuses GEMINI_API_KEY from Free AI Stack .env if present.".to_string(),
            docs_urls: vec![
                "https://ai.google.dev/gemini-api/docs/image-generation".to_string(),
                "https://ai.google.dev/gemini-api/docs/pricing".to_string(),
            ],
        },
        CloudMediaProviderInfo {
            id: "openai_compatible".to_string(),
            name: "OpenAI-Compatible Image API".to_string(),
            categories: vec!["image".to_string()],
            free_tier: false,
            configured: oai_configured,
            key_source: if oai_configured {
                Some("secret_store".to_string())
            } else {
                None
            },
            default_image_model: oai_model,
            default_video_model: None,
            estimated_image_cost_usd: None,
            estimated_video_cost_usd: None,
            pricing_note: "Paid / unknown cost behind human approval. Requires custom base_url (https://), api_key (in secret store), and model.".to_string(),
            docs_urls: Vec::new(),
        },
    ]
}

pub fn providers_response(home: &Path, prefs: &LocalModelsPrefs) -> CloudMediaProvidersResponse {
    CloudMediaProvidersResponse {
        providers: cloud_media_providers(home, prefs),
        free_video_available: false,
        free_video_note: FREE_VIDEO_NOTE.to_string(),
        modal_gpu_note: MODAL_GPU_NOTE.to_string(),
    }
}

pub(crate) fn cloud_availability_for(
    home: &Path,
    prefs: &LocalModelsPrefs,
    category: ModelCategory,
    allow_ambient_sources: bool,
) -> CloudAvailability {
    let cat_str = category.as_str();
    let mut avail = CloudAvailability::default();
    for p in cloud_media_providers_with(home, prefs, allow_ambient_sources) {
        if p.configured && p.categories.iter().any(|c| c == cat_str) {
            if p.free_tier {
                avail.free = true;
            } else {
                avail.paid = true;
            }
        }
    }
    avail
}

pub fn update_cloud_media_config(
    home: &Path,
    update: CloudMediaConfigUpdate,
) -> Result<CloudMediaProvidersResponse, (StatusCode, String)> {
    let mut prefs = load_prefs(home);

    fn apply_field(slot: &mut Option<String>, incoming: Option<String>) {
        if let Some(val) = incoming {
            let trimmed = val.trim();
            if trimmed.is_empty() {
                *slot = None;
            } else {
                *slot = Some(trimmed.to_string());
            }
        }
    }

    if let Some(ref raw_url) = update.openai_compatible_base_url {
        let trimmed = raw_url.trim();
        if !trimmed.is_empty() {
            let parsed = reqwest::Url::parse(trimmed).map_err(|_| {
                (
                    StatusCode::BAD_REQUEST,
                    "openai_compatible_base_url must be a valid https:// URL.".to_string(),
                )
            })?;
            if parsed.scheme() != "https" {
                return Err((
                    StatusCode::BAD_REQUEST,
                    "openai_compatible_base_url must use https://.".to_string(),
                ));
            }
            if !parsed.username().is_empty() || parsed.password().is_some() {
                return Err((
                    StatusCode::BAD_REQUEST,
                    "openai_compatible_base_url cannot include embedded credentials.".to_string(),
                ));
            }
            if let Some(host) = parsed.host_str() {
                if let Ok(ip) = host.trim_matches(['[', ']']).parse::<IpAddr>() {
                    if is_disallowed_ip(ip) {
                        return Err((
                            StatusCode::BAD_REQUEST,
                            "openai_compatible_base_url cannot point to a private, loopback, or link-local IP address.".to_string(),
                        ));
                    }
                }
                if host.eq_ignore_ascii_case("localhost") {
                    return Err((
                        StatusCode::BAD_REQUEST,
                        "openai_compatible_base_url cannot point to localhost.".to_string(),
                    ));
                }
            }
        }
    }

    // Store ALL API keys exclusively in OSminiAI's private secret store (never in local_models.json).
    let secret_updates: [(&str, Option<&str>); 6] = [
        ("CLOUDFLARE_API_TOKEN", update.cloudflare_api_token.as_deref()),
        ("XAI_API_KEY", update.xai_api_key.as_deref()),
        ("FAL_KEY", update.fal_api_key.as_deref()),
        ("OPENROUTER_API_KEY", update.openrouter_api_key.as_deref()),
        ("GEMINI_API_KEY", update.gemini_api_key.as_deref()),
        (
            "OPENAI_COMPATIBLE_API_KEY",
            update.openai_compatible_api_key.as_deref(),
        ),
    ];
    for (env_key, maybe_val) in secret_updates {
        if let Some(raw) = maybe_val {
            save_cloud_media_secret(home, env_key, Some(raw))
                .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
        }
    }

    // Store only non-secret config in LocalModelsPrefs (`local_models.json`).
    let c = &mut prefs.cloud_media;
    apply_field(&mut c.cloudflare_account_id, update.cloudflare_account_id);
    if let Some(confirmed) = update.cloudflare_free_plan_confirmed {
        c.cloudflare_free_plan_confirmed = confirmed;
    }
    apply_field(&mut c.openrouter_model, update.openrouter_model);
    apply_field(&mut c.gemini_model, update.gemini_model);
    apply_field(
        &mut c.openai_compatible_base_url,
        update.openai_compatible_base_url,
    );
    apply_field(
        &mut c.openai_compatible_model,
        update.openai_compatible_model,
    );
    apply_field(
        &mut c.preferred_image_provider,
        update.preferred_image_provider,
    );
    apply_field(
        &mut c.preferred_video_provider,
        update.preferred_video_provider,
    );

    save_prefs(home, &prefs).map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Could not save cloud media settings: {e}"),
        )
    })?;

    Ok(providers_response(home, &prefs))
}

// ---------------------------------------------------------------------------
// SSRF protection, IP pinning, magic bytes, and bounded media download
// ---------------------------------------------------------------------------

pub fn is_disallowed_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_disallowed_ipv4(v4),
        IpAddr::V6(v6) => is_disallowed_ipv6(v6),
    }
}

fn is_disallowed_ipv4(ip: Ipv4Addr) -> bool {
    let [a, b, _, _] = ip.octets();
    ip.is_loopback() // 127.0.0.0/8
        || ip.is_private() // 10.0.0.0/8, 172.16.0.0/12, 192.168.0.0/16
        || ip.is_link_local() // 169.254.0.0/16
        || ip.is_broadcast() // 255.255.255.255
        || ip.is_multicast() // 224.0.0.0/4
        || ip.is_unspecified() // 0.0.0.0
        || (a == 100 && (b & 0b1100_0000) == 64) // 100.64.0.0/10 (CGNAT)
        || a == 0 // 0.0.0.0/8
        || a >= 240 // 240.0.0.0/4 reserved
}

fn is_disallowed_ipv6(ip: Ipv6Addr) -> bool {
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_disallowed_ipv4(v4);
    }
    let segs = ip.segments();
    // NAT64 well-known prefix 64:ff9b::/96 wrapping an IPv4 address.
    if segs[0] == 0x0064 && segs[1] == 0xff9b && segs[2..6] == [0, 0, 0, 0] {
        let embedded = Ipv4Addr::new(
            (segs[6] >> 8) as u8,
            (segs[6] & 0xff) as u8,
            (segs[7] >> 8) as u8,
            (segs[7] & 0xff) as u8,
        );
        if is_disallowed_ipv4(embedded) {
            return true;
        }
    }
    ip.is_loopback() // ::1
        || ip.is_unspecified() // ::
        || ip.is_multicast() // ff00::/8
        || (segs[0] & 0xfe00) == 0xfc00 // fc00::/7 unique local (ULA)
        || (segs[0] & 0xffc0) == 0xfe80 // fe80::/10 link-local
}

fn validate_same_origin_url(base_url: &str, candidate_url: &str) -> Result<(), String> {
    let base = reqwest::Url::parse(base_url.trim())
        .map_err(|_| "Invalid provider base URL.".to_string())?;
    let cand = reqwest::Url::parse(candidate_url.trim())
        .map_err(|_| "Invalid provider status/response URL.".to_string())?;
    if base.scheme() != cand.scheme()
        || base.host_str() != cand.host_str()
        || base.port_or_known_default() != cand.port_or_known_default()
    {
        return Err(
            "Refused provider poll/response URL pointing to a different host than the provider endpoint."
                .to_string(),
        );
    }
    Ok(())
}

pub async fn validate_outbound_url_ssrf(
    url_str: &str,
    allow_loopback_for_test: bool,
) -> Result<(reqwest::Url, String, SocketAddr), String> {
    let url = reqwest::Url::parse(url_str.trim())
        .map_err(|_| "Refused invalid remote URL.".to_string())?;

    if !url.username().is_empty() || url.password().is_some() {
        return Err("Refused remote URL with embedded credentials.".to_string());
    }

    let host = url
        .host_str()
        .ok_or_else(|| "Refused remote URL without a host.".to_string())?
        .to_string();
    let host_unbracketed = host.trim_matches(['[', ']']).to_string();

    let is_loopback_literal = matches!(
        host_unbracketed.to_ascii_lowercase().as_str(),
        "127.0.0.1" | "localhost" | "::1"
    );

    match url.scheme() {
        "https" => {}
        "http" if allow_loopback_for_test && is_loopback_literal => {}
        _ => {
            return Err("Refused non-HTTPS URL for security (SSRF protection).".to_string());
        }
    }

    let port = url
        .port_or_known_default()
        .ok_or_else(|| "Refused remote URL without a valid port.".to_string())?;

    // Check IP literals directly (covers IPv4-mapped IPv6 like ::ffff:127.0.0.1 deterministically
    // without relying on OS DNS resolver behavior for IPv6 literals).
    let addrs: Vec<SocketAddr> = if let Ok(literal_ip) = host_unbracketed.parse::<IpAddr>() {
        vec![SocketAddr::new(literal_ip, port)]
    } else {
        tokio::net::lookup_host((host_unbracketed.as_str(), port))
            .await
            .map_err(|e| format!("Could not resolve host '{host_unbracketed}': {e}"))?
            .collect()
    };

    if addrs.is_empty() {
        return Err(format!(
            "Host '{host_unbracketed}' did not resolve to any IP address."
        ));
    }

    for addr in &addrs {
        let ip = addr.ip();
        if allow_loopback_for_test && ip.is_loopback() {
            continue;
        }
        if is_disallowed_ip(ip) {
            return Err(format!(
                "Refused URL resolving to disallowed/private IP address ({ip}) for SSRF protection."
            ));
        }
    }

    let pinned_addr = addrs[0];
    Ok((url, host_unbracketed, pinned_addr))
}

fn build_pinned_client(
    host: &str,
    pinned_addr: SocketAddr,
    timeout: Duration,
    allow_loopback_for_test: bool,
) -> Result<reqwest::Client, String> {
    let mut builder = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(15))
        .timeout(timeout)
        .resolve(host, pinned_addr);
    if allow_loopback_for_test {
        builder = builder.no_proxy();
    }
    builder
        .build()
        .map_err(|e| format!("Could not create HTTP client: {e}"))
}

/// Detect and validate media file magic bytes. Returns the canonical file extension.
pub fn detect_media_magic(bytes: &[u8], category: ModelCategory) -> Result<&'static str, String> {
    match category {
        ModelCategory::Image => {
            if bytes.len() >= 4 && bytes[..4] == [0x89, b'P', b'N', b'G'] {
                Ok("png")
            } else if bytes.len() >= 3 && bytes[..3] == [0xFF, 0xD8, 0xFF] {
                Ok("jpg")
            } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
                Ok("webp")
            } else {
                Err("Downloaded image data failed magic-byte validation (expected PNG, JPEG, or WEBP).".to_string())
            }
        }
        ModelCategory::Video => {
            if bytes.len() >= 12 && &bytes[4..8] == b"ftyp" {
                Ok("mp4")
            } else {
                Err("Downloaded video data failed magic-byte validation (expected MP4 ftyp header).".to_string())
            }
        }
        ModelCategory::Coding => Err("Invalid media category.".to_string()),
    }
}

/// Download remote media bytes with IP-pinned SSRF protection, no redirects, streaming size limit,
/// cancellation support, timeout, and magic-byte validation.
pub async fn download_media_url_checked(
    url_str: &str,
    category: ModelCategory,
    max_bytes: usize,
    timeout: Duration,
    mut cancel_rx: Option<&mut tokio::sync::watch::Receiver<bool>>,
    allow_loopback_for_test: bool,
) -> Result<(Vec<u8>, &'static str), String> {
    let (url, host, pinned_addr) =
        validate_outbound_url_ssrf(url_str, allow_loopback_for_test).await?;
    let client = build_pinned_client(&host, pinned_addr, timeout, allow_loopback_for_test)?;

    let deadline = tokio::time::Instant::now() + timeout;

    let send_fut = client.get(url).send();
    let mut resp = if let Some(rx) = cancel_rx.as_deref_mut() {
        tokio::select! {
            _ = rx.changed() => {
                return Err("Media generation was cancelled.".to_string());
            }
            _ = tokio::time::sleep_until(deadline) => {
                return Err("Timed out downloading generated media.".to_string());
            }
            r = send_fut => r.map_err(|e| format!("Failed downloading generated media: {e}"))?,
        }
    } else {
        tokio::select! {
            _ = tokio::time::sleep_until(deadline) => {
                return Err("Timed out downloading generated media.".to_string());
            }
            r = send_fut => r.map_err(|e| format!("Failed downloading generated media: {e}"))?,
        }
    };

    if resp.status().is_redirection() {
        return Err("Refused HTTP redirect while downloading generated media.".to_string());
    }
    if !resp.status().is_success() {
        return Err(format!(
            "Downloading generated media failed with HTTP {}.",
            resp.status().as_u16()
        ));
    }
    if let Some(len) = resp.content_length() {
        if len > max_bytes as u64 {
            return Err(format!(
                "Generated media exceeds the maximum allowed size ({} bytes > {} bytes).",
                len, max_bytes
            ));
        }
    }

    let mut buf = Vec::new();
    loop {
        if let Some(rx) = cancel_rx.as_deref() {
            if *rx.borrow() {
                return Err("Media generation was cancelled.".to_string());
            }
        }
        let next_chunk = if let Some(rx) = cancel_rx.as_deref_mut() {
            tokio::select! {
                _ = rx.changed() => {
                    if *rx.borrow() {
                        return Err("Media generation was cancelled.".to_string());
                    }
                    continue;
                }
                _ = tokio::time::sleep_until(deadline) => {
                    return Err("Timed out downloading generated media.".to_string());
                }
                c = resp.chunk() => c,
            }
        } else {
            tokio::select! {
                _ = tokio::time::sleep_until(deadline) => {
                    return Err("Timed out downloading generated media.".to_string());
                }
                c = resp.chunk() => c,
            }
        };

        match next_chunk {
            Ok(Some(chunk)) => {
                if buf.len().saturating_add(chunk.len()) > max_bytes {
                    return Err(format!(
                        "Generated media exceeded the maximum allowed size ({} bytes).",
                        max_bytes
                    ));
                }
                buf.extend_from_slice(&chunk);
            }
            Ok(None) => break,
            Err(e) => {
                return Err(format!("Failed reading generated media stream: {e}"));
            }
        }
    }

    let ext = detect_media_magic(&buf, category)?;
    Ok((buf, ext))
}

fn decode_base64_or_data_url(
    raw: &str,
    category: ModelCategory,
) -> Result<(Vec<u8>, &'static str), String> {
    let trimmed = raw.trim();
    let b64_payload = if let Some(rest) = trimmed.strip_prefix("data:") {
        let (_, encoded) = rest
            .split_once(";base64,")
            .ok_or_else(|| "Unsupported data URI format in cloud media response.".to_string())?;
        encoded.trim()
    } else {
        trimmed
    };
    let max_bytes = match category {
        ModelCategory::Video => MAX_VIDEO_BYTES,
        _ => MAX_IMAGE_BYTES,
    };
    if (b64_payload.len() / 4) * 3 > max_bytes + 64 {
        return Err(format!(
            "Cloud media base64 payload exceeds maximum size ({max_bytes} bytes)."
        ));
    }
    let cleaned: String = b64_payload
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(&cleaned)
        .map_err(|e| format!("Could not decode base64 media payload: {e}"))?;
    if bytes.len() > max_bytes {
        return Err(format!(
            "Decoded cloud media exceeds maximum allowed size ({max_bytes} bytes)."
        ));
    }
    let ext = detect_media_magic(&bytes, category)?;
    Ok((bytes, ext))
}

// ---------------------------------------------------------------------------
// Provider selection & invocation
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
enum SelectedProvider {
    CloudflareWorkersAi {
        base_url: String,
        account_id: String,
        api_token: String,
        model: String,
        free_plan_confirmed: bool,
    },
    Xai {
        base_url: String,
        api_key: String,
        model: String,
        category: ModelCategory,
    },
    Fal {
        base_url: String,
        api_key: String,
        model: String,
    },
    OpenRouter {
        base_url: String,
        api_key: String,
        model: String,
    },
    Gemini {
        base_url: String,
        api_key: String,
        model: String,
    },
    OpenAiCompatible {
        base_url: String,
        api_key: String,
        model: String,
    },
}

impl SelectedProvider {
    fn id(&self) -> &'static str {
        match self {
            SelectedProvider::CloudflareWorkersAi { .. } => "cloudflare_workers_ai",
            SelectedProvider::Xai { .. } => "xai",
            SelectedProvider::Fal { .. } => "fal",
            SelectedProvider::OpenRouter { .. } => "openrouter",
            SelectedProvider::Gemini { .. } => "gemini",
            SelectedProvider::OpenAiCompatible { .. } => "openai_compatible",
        }
    }

    fn model(&self) -> &str {
        match self {
            SelectedProvider::CloudflareWorkersAi { model, .. }
            | SelectedProvider::Xai { model, .. }
            | SelectedProvider::Fal { model, .. }
            | SelectedProvider::OpenRouter { model, .. }
            | SelectedProvider::Gemini { model, .. }
            | SelectedProvider::OpenAiCompatible { model, .. } => model,
        }
    }

    fn is_free(&self) -> bool {
        matches!(
            self,
            SelectedProvider::CloudflareWorkersAi {
                free_plan_confirmed: true,
                ..
            }
        )
    }

    fn estimated_cost_usd(&self, clamped_duration_secs: u32) -> Option<f64> {
        match self {
            SelectedProvider::CloudflareWorkersAi {
                free_plan_confirmed,
                ..
            } => {
                if *free_plan_confirmed {
                    Some(0.0)
                } else {
                    None
                }
            }
            SelectedProvider::Xai { category, .. } => match category {
                ModelCategory::Video => {
                    let raw = XAI_VIDEO_COST_PER_SEC_USD * (clamped_duration_secs as f64);
                    Some((raw * 100.0).round() / 100.0)
                }
                _ => Some(XAI_IMAGE_COST_USD),
            },
            SelectedProvider::Fal { .. } => Some(FAL_VIDEO_FLAT_COST_USD),
            SelectedProvider::OpenRouter { .. } => Some(OPENROUTER_IMAGE_COST_USD),
            SelectedProvider::Gemini { .. } => Some(GEMINI_IMAGE_COST_USD),
            SelectedProvider::OpenAiCompatible { .. } => None,
        }
    }

    fn pricing_note(&self, clamped_duration_secs: u32) -> String {
        match self {
            SelectedProvider::CloudflareWorkersAi {
                free_plan_confirmed,
                ..
            } => {
                if *free_plan_confirmed {
                    "Free tier confirmed (up to 10,000 Neurons/day on Workers Free).".to_string()
                } else {
                    CLOUDFLARE_UNCONFIRMED_PRICING_NOTE.to_string()
                }
            }
            SelectedProvider::Xai { category, .. } => match category {
                ModelCategory::Video => {
                    let est = XAI_VIDEO_COST_PER_SEC_USD * (clamped_duration_secs as f64);
                    format!(
                        "Paid cloud video (~$0.02/sec at 480p, estimated ${est:.2} for {clamped_duration_secs}s)."
                    )
                }
                _ => "Paid cloud image ($0.04/image).".to_string(),
            },
            SelectedProvider::Fal { .. } => {
                "Paid cloud video via fal.ai ($0.15 flat per video).".to_string()
            }
            SelectedProvider::OpenRouter { .. } => {
                "Paid cloud image via OpenRouter ($0.0225/image, high_1k).".to_string()
            }
            SelectedProvider::Gemini { .. } => {
                "Paid cloud image via Google Gemini (conservative upper estimate $0.08/image for 1K; treated as paid behind approval).".to_string()
            }
            SelectedProvider::OpenAiCompatible { .. } => {
                "Paid / unknown cost on your custom OpenAI-compatible image endpoint.".to_string()
            }
        }
    }

    fn secrets(&self) -> Vec<&str> {
        match self {
            SelectedProvider::CloudflareWorkersAi {
                account_id,
                api_token,
                ..
            } => vec![api_token.as_str(), account_id.as_str()],
            SelectedProvider::Xai { api_key, .. }
            | SelectedProvider::Fal { api_key, .. }
            | SelectedProvider::OpenRouter { api_key, .. }
            | SelectedProvider::Gemini { api_key, .. }
            | SelectedProvider::OpenAiCompatible { api_key, .. } => vec![api_key.as_str()],
        }
    }
}

fn try_build_provider(
    id: &str,
    category: ModelCategory,
    home: &Path,
    prefs: &LocalModelsPrefs,
    opts: &CloudMediaTestOptions,
) -> Result<SelectedProvider, String> {
    let cfg = &prefs.cloud_media;
    match id {
        "cloudflare_workers_ai" => {
            if category != ModelCategory::Image {
                return Err(
                    "Cloudflare Workers AI only supports image generation, not video.".to_string(),
                );
            }
            // NEVER read ambient CLOUDFLARE_ACCOUNT_ID or CLOUDFLARE_API_TOKEN env vars!
            let account = clean_opt(cfg.cloudflare_account_id.as_deref()).ok_or_else(|| {
                "Cloudflare Workers AI requires cloudflare_account_id in OSminiAI settings."
                    .to_string()
            })?;
            let token = lookup_secret_store_only(home, "CLOUDFLARE_API_TOKEN").ok_or_else(|| {
                "Cloudflare Workers AI requires CLOUDFLARE_API_TOKEN saved in OSminiAI's secret store."
                    .to_string()
            })?;
            Ok(SelectedProvider::CloudflareWorkersAi {
                base_url: opts
                    .cloudflare_base
                    .clone()
                    .unwrap_or_else(|| CLOUDFLARE_DEFAULT_BASE.to_string()),
                account_id: account,
                api_token: token.value,
                model: CLOUDFLARE_DEFAULT_MODEL.to_string(),
                free_plan_confirmed: cfg.cloudflare_free_plan_confirmed,
            })
        }
        "xai" => {
            let api_key =
                lookup_secret_with_stack_reuse(home, "XAI_API_KEY", opts.allow_ambient_sources)
                    .ok_or_else(|| "xAI cloud media requires XAI_API_KEY.".to_string())?;
            let model = match category {
                ModelCategory::Video => XAI_DEFAULT_VIDEO_MODEL.to_string(),
                _ => XAI_DEFAULT_IMAGE_MODEL.to_string(),
            };
            Ok(SelectedProvider::Xai {
                base_url: opts
                    .xai_base
                    .clone()
                    .unwrap_or_else(|| XAI_DEFAULT_BASE.to_string()),
                api_key: api_key.value,
                model,
                category,
            })
        }
        "fal" => {
            if category != ModelCategory::Video {
                return Err("fal.ai cloud media provider is configured for video generation.".to_string());
            }
            // FAL_KEY is read ONLY from OSminiAI's secret store (no ambient env fallback).
            let api_key = lookup_secret_store_only(home, "FAL_KEY").ok_or_else(|| {
                "fal.ai video generation requires FAL_KEY saved in OSminiAI's secret store."
                    .to_string()
            })?;
            Ok(SelectedProvider::Fal {
                base_url: opts
                    .fal_base
                    .clone()
                    .unwrap_or_else(|| FAL_DEFAULT_BASE.to_string()),
                api_key: api_key.value,
                model: FAL_DEFAULT_VIDEO_MODEL.to_string(),
            })
        }
        "openrouter" => {
            if category != ModelCategory::Image {
                return Err("OpenRouter cloud media only supports image generation.".to_string());
            }
            let api_key = lookup_secret_with_stack_reuse(
                home,
                "OPENROUTER_API_KEY",
                opts.allow_ambient_sources,
            )
            .ok_or_else(|| "OpenRouter image generation requires OPENROUTER_API_KEY.".to_string())?;
            let model = clean_opt(cfg.openrouter_model.as_deref())
                .unwrap_or_else(|| OPENROUTER_DEFAULT_MODEL.to_string());
            Ok(SelectedProvider::OpenRouter {
                base_url: opts
                    .openrouter_base
                    .clone()
                    .unwrap_or_else(|| OPENROUTER_DEFAULT_BASE.to_string()),
                api_key: api_key.value,
                model,
            })
        }
        "gemini" => {
            if category != ModelCategory::Image {
                return Err("Google Gemini cloud media only supports image generation.".to_string());
            }
            let api_key =
                lookup_secret_with_stack_reuse(home, "GEMINI_API_KEY", opts.allow_ambient_sources)
                    .ok_or_else(|| {
                        "Google Gemini image generation requires GEMINI_API_KEY.".to_string()
                    })?;
            let model = clean_opt(cfg.gemini_model.as_deref())
                .unwrap_or_else(|| GEMINI_DEFAULT_MODEL.to_string());
            Ok(SelectedProvider::Gemini {
                base_url: opts
                    .gemini_base
                    .clone()
                    .unwrap_or_else(|| GEMINI_DEFAULT_BASE.to_string()),
                api_key: api_key.value,
                model,
            })
        }
        "openai_compatible" => {
            if category != ModelCategory::Image {
                return Err(
                    "OpenAI-compatible cloud media only supports image generation.".to_string(),
                );
            }
            let base_url = clean_opt(cfg.openai_compatible_base_url.as_deref()).ok_or_else(|| {
                "OpenAI-compatible provider requires openai_compatible_base_url.".to_string()
            })?;
            let api_key = lookup_secret_store_only(home, "OPENAI_COMPATIBLE_API_KEY")
                .ok_or_else(|| {
                    "OpenAI-compatible provider requires OPENAI_COMPATIBLE_API_KEY in OSminiAI's secret store.".to_string()
                })?;
            let model = clean_opt(cfg.openai_compatible_model.as_deref()).ok_or_else(|| {
                "OpenAI-compatible provider requires openai_compatible_model.".to_string()
            })?;
            Ok(SelectedProvider::OpenAiCompatible {
                base_url: base_url.trim_end_matches('/').to_string(),
                api_key: api_key.value,
                model,
            })
        }
        other => Err(format!(
            "Unknown cloud media provider '{other}'. Valid providers: cloudflare_workers_ai, xai, fal, openrouter, gemini, openai_compatible."
        )),
    }
}

fn select_provider_candidates(
    explicit: Option<&str>,
    category: ModelCategory,
    home: &Path,
    prefs: &LocalModelsPrefs,
    opts: &CloudMediaTestOptions,
) -> Result<Vec<SelectedProvider>, String> {
    if let Some(id) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        return Ok(vec![try_build_provider(
            &id.to_ascii_lowercase(),
            category,
            home,
            prefs,
            opts,
        )?]);
    }

    // Order: always prefer confirmed free tier first (`cloudflare_workers_ai` when free plan is
    // confirmed), then user's preferred provider (if set), then remaining configured providers.
    let mut order: Vec<String> = Vec::new();
    match category {
        ModelCategory::Image => {
            if prefs.cloud_media.cloudflare_free_plan_confirmed {
                order.push("cloudflare_workers_ai".to_string());
            }
            if let Some(pref) = clean_opt(prefs.cloud_media.preferred_image_provider.as_deref()) {
                let p = pref.to_ascii_lowercase();
                if !order.contains(&p) {
                    order.push(p);
                }
            }
            for fallback in [
                "cloudflare_workers_ai",
                "xai",
                "openrouter",
                "gemini",
                "openai_compatible",
            ] {
                if !order.iter().any(|x| x == fallback) {
                    order.push(fallback.to_string());
                }
            }
        }
        ModelCategory::Video => {
            if let Some(pref) = clean_opt(prefs.cloud_media.preferred_video_provider.as_deref()) {
                order.push(pref.to_ascii_lowercase());
            }
            for fallback in ["xai", "fal"] {
                if !order.iter().any(|x| x == fallback) {
                    order.push(fallback.to_string());
                }
            }
        }
        ModelCategory::Coding => {
            return Err("Cloud media only supports image or video categories.".to_string());
        }
    }

    let mut candidates = Vec::new();
    for id in order {
        if let Ok(selected) = try_build_provider(&id, category, home, prefs, opts) {
            candidates.push(selected);
        }
    }

    if !candidates.is_empty() {
        return Ok(candidates);
    }

    if category == ModelCategory::Video {
        Err(format!(
            "No cloud video provider is configured. {FREE_VIDEO_NOTE}"
        ))
    } else {
        Err("No cloud image provider is configured yet. Add Cloudflare Workers AI, xAI, OpenRouter, Gemini, or an OpenAI-compatible image provider in settings.".to_string())
    }
}

async fn post_json_ssrf_checked(
    url_str: &str,
    headers: &[(&str, String)],
    body: &Value,
    timeout: Duration,
    cancel_rx: &mut tokio::sync::watch::Receiver<bool>,
    allow_loopback_for_test: bool,
) -> Result<(StatusCode, Value, String), String> {
    let (url, host, pinned_addr) =
        validate_outbound_url_ssrf(url_str, allow_loopback_for_test).await?;
    let client = build_pinned_client(&host, pinned_addr, timeout, allow_loopback_for_test)?;

    let mut req = client.post(url).json(body);
    for (k, v) in headers {
        req = req.header(*k, v);
    }

    let deadline = tokio::time::Instant::now() + timeout;
    let resp = tokio::select! {
        _ = cancel_rx.changed() => {
            return Err("Media generation was cancelled.".to_string());
        }
        _ = tokio::time::sleep_until(deadline) => {
            return Err("Timed out waiting for cloud media provider.".to_string());
        }
        r = req.send() => r.map_err(|e| format!("Cloud media request failed: {e}"))?,
    };

    let status = resp.status();
    if status.is_redirection() {
        return Err("Refused HTTP redirect from cloud media provider.".to_string());
    }
    let text = tokio::select! {
        _ = cancel_rx.changed() => {
            return Err("Media generation was cancelled.".to_string());
        }
        _ = tokio::time::sleep_until(deadline) => {
            return Err("Timed out reading cloud media response.".to_string());
        }
        t = resp.text() => t.map_err(|e| format!("Failed reading cloud media response: {e}"))?,
    };
    let json_val = serde_json::from_str::<Value>(&text).unwrap_or(Value::Null);
    Ok((status, json_val, text))
}

async fn get_json_ssrf_checked(
    url_str: &str,
    headers: &[(&str, String)],
    timeout: Duration,
    cancel_rx: &mut tokio::sync::watch::Receiver<bool>,
    allow_loopback_for_test: bool,
) -> Result<(StatusCode, Value, String), String> {
    let (url, host, pinned_addr) =
        validate_outbound_url_ssrf(url_str, allow_loopback_for_test).await?;
    let client = build_pinned_client(&host, pinned_addr, timeout, allow_loopback_for_test)?;

    let mut req = client.get(url);
    for (k, v) in headers {
        req = req.header(*k, v);
    }

    let deadline = tokio::time::Instant::now() + timeout;
    let resp = tokio::select! {
        _ = cancel_rx.changed() => {
            return Err("Media generation was cancelled.".to_string());
        }
        _ = tokio::time::sleep_until(deadline) => {
            return Err("Timed out polling cloud media provider.".to_string());
        }
        r = req.send() => r.map_err(|e| format!("Cloud media poll failed: {e}"))?,
    };

    let status = resp.status();
    if status.is_redirection() {
        return Err("Refused HTTP redirect while polling cloud media provider.".to_string());
    }
    let text = resp
        .text()
        .await
        .map_err(|e| format!("Failed reading cloud media poll response: {e}"))?;
    let json_val = serde_json::from_str::<Value>(&text).unwrap_or(Value::Null);
    Ok((status, json_val, text))
}

#[allow(clippy::too_many_arguments)]
async fn invoke_provider(
    provider: &SelectedProvider,
    prompt: &str,
    negative_prompt: &str,
    steps: Option<u32>,
    seed: Option<u64>,
    req_width: Option<u32>,
    req_height: Option<u32>,
    req_length: Option<u32>,
    clamped_width: u32,
    clamped_height: u32,
    clamped_duration_secs: u32,
    registry: &MediaJobRegistry,
    job_id: &str,
    cancel_rx: &mut tokio::sync::watch::Receiver<bool>,
    opts: &CloudMediaTestOptions,
) -> Result<(Vec<u8>, &'static str), String> {
    let allow_loopback = opts.allow_loopback_for_test;
    let size_str = format!("{clamped_width}x{clamped_height}");
    let img_ar = image_aspect_ratio(clamped_width, clamped_height);
    let vid_ar = video_aspect_ratio(req_width, req_height);
    match provider {
        SelectedProvider::CloudflareWorkersAi {
            base_url,
            account_id,
            api_token,
            model,
            ..
        } => {
            registry.set_state(job_id, "running", "Generating image on Cloudflare Workers AI");
            let url = format!(
                "{}/client/v4/accounts/{}/ai/run/{}",
                base_url.trim_end_matches('/'),
                account_id,
                model
            );
            let clamped_steps = steps.unwrap_or(4).clamp(1, 8);
            let mut body_map = serde_json::Map::new();
            body_map.insert("prompt".to_string(), json!(prompt));
            body_map.insert("steps".to_string(), json!(clamped_steps));
            if let Some(s) = seed {
                body_map.insert("seed".to_string(), json!(s));
            }
            let body = Value::Object(body_map);
            let headers = vec![("Authorization", format!("Bearer {api_token}"))];
            let (status, val, text) = post_json_ssrf_checked(
                &url,
                &headers,
                &body,
                IMAGE_TIMEOUT,
                cancel_rx,
                allow_loopback,
            )
            .await?;
            if !status.is_success() {
                return Err(format!(
                    "Cloudflare Workers AI returned HTTP {}: {}",
                    status.as_u16(),
                    text.trim()
                ));
            }
            let b64 = val["result"]["image"].as_str().ok_or_else(|| {
                "Cloudflare Workers AI response did not contain result.image.".to_string()
            })?;
            decode_base64_or_data_url(b64, ModelCategory::Image)
        }
        SelectedProvider::Xai {
            base_url,
            api_key,
            model,
            category: ModelCategory::Image,
        } => {
            registry.set_state(job_id, "running", "Generating image on xAI");
            let url = format!("{}/v1/images/generations", base_url.trim_end_matches('/'));
            let body = json!({
                "model": model,
                "prompt": prompt,
                "aspect_ratio": img_ar,
                "resolution": "1k",
                "response_format": "b64_json",
            });
            let headers = vec![("Authorization", format!("Bearer {api_key}"))];
            let (status, val, text) = post_json_ssrf_checked(
                &url,
                &headers,
                &body,
                IMAGE_TIMEOUT,
                cancel_rx,
                allow_loopback,
            )
            .await?;
            if !status.is_success() {
                return Err(format!(
                    "xAI image API returned HTTP {}: {}",
                    status.as_u16(),
                    text.trim()
                ));
            }
            if let Some(b64) = val["data"][0]["b64_json"].as_str() {
                decode_base64_or_data_url(b64, ModelCategory::Image)
            } else if let Some(img_url) = val["data"][0]["url"].as_str() {
                download_media_url_checked(
                    img_url,
                    ModelCategory::Image,
                    MAX_IMAGE_BYTES,
                    IMAGE_TIMEOUT,
                    Some(cancel_rx),
                    allow_loopback,
                )
                .await
            } else {
                Err("xAI image response did not include data[0].b64_json or data[0].url.".to_string())
            }
        }
        SelectedProvider::Xai {
            base_url,
            api_key,
            model,
            category: ModelCategory::Video,
        } => {
            registry.set_state(job_id, "running", "Submitting video job to xAI");
            let create_url = format!("{}/v1/videos/generations", base_url.trim_end_matches('/'));
            let body = json!({
                "model": model,
                "prompt": prompt,
                "duration": clamped_duration_secs,
                "aspect_ratio": vid_ar,
                "resolution": "480p",
            });
            let headers = vec![("Authorization", format!("Bearer {api_key}"))];
            let (status, val, text) = post_json_ssrf_checked(
                &create_url,
                &headers,
                &body,
                Duration::from_secs(60),
                cancel_rx,
                allow_loopback,
            )
            .await?;
            if !status.is_success() {
                return Err(format!(
                    "xAI video API returned HTTP {}: {}",
                    status.as_u16(),
                    text.trim()
                ));
            }
            let request_id = val["request_id"]
                .as_str()
                .or_else(|| val["id"].as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "xAI video API did not return a request_id.".to_string())?
                .to_string();

            let poll_url = format!(
                "{}/v1/videos/{}",
                base_url.trim_end_matches('/'),
                request_id
            );
            let deadline = tokio::time::Instant::now() + VIDEO_TIMEOUT;
            let poll_interval = opts
                .video_poll_interval
                .unwrap_or(Duration::from_secs(2));

            let video_url = loop {
                if *cancel_rx.borrow() {
                    return Err("Media generation was cancelled.".to_string());
                }
                if tokio::time::Instant::now() >= deadline {
                    return Err("Timed out waiting for xAI video generation.".to_string());
                }
                registry.set_state(job_id, "running", "Generating video on xAI");
                let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
                let (p_status, p_val, p_text) = get_json_ssrf_checked(
                    &poll_url,
                    &headers,
                    remaining.min(Duration::from_secs(30)),
                    cancel_rx,
                    allow_loopback,
                )
                .await?;
                if !p_status.is_success() {
                    return Err(format!(
                        "xAI video status returned HTTP {}: {}",
                        p_status.as_u16(),
                        p_text.trim()
                    ));
                }
                let st = p_val["status"]
                    .as_str()
                    .unwrap_or("")
                    .trim()
                    .to_ascii_lowercase();
                if matches!(st.as_str(), "failed" | "error" | "expired" | "cancelled") {
                    let detail = p_val["error"]
                        .as_str()
                        .or_else(|| p_val["error"]["message"].as_str())
                        .unwrap_or(if st == "expired" {
                            "xAI video generation request expired."
                        } else {
                            "xAI video generation failed."
                        });
                    return Err(detail.to_string());
                }
                if let Some(url) = p_val["video"]["url"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    break url.to_string();
                }
                if st == "done" {
                    return Err(
                        "xAI video status reported 'done' without video.url.".to_string(),
                    );
                }

                tokio::select! {
                    _ = cancel_rx.changed() => {
                        if *cancel_rx.borrow() {
                            return Err("Media generation was cancelled.".to_string());
                        }
                    }
                    _ = tokio::time::sleep(poll_interval) => {}
                }
            };

            registry.set_state(job_id, "running", "Downloading generated video");
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            download_media_url_checked(
                &video_url,
                ModelCategory::Video,
                MAX_VIDEO_BYTES,
                remaining.max(Duration::from_secs(10)),
                Some(cancel_rx),
                allow_loopback,
            )
            .await
        }
        SelectedProvider::Xai {
            category: ModelCategory::Coding,
            ..
        } => Err("Invalid media category.".to_string()),
        SelectedProvider::Fal {
            base_url,
            api_key,
            model,
        } => {
            registry.set_state(job_id, "running", "Submitting video job to fal.ai");
            let submit_url = format!("{}/{}", base_url.trim_end_matches('/'), model);
            // Default 81 frames (clamped 17..=161).
            let num_frames = req_length
                .map(|l| l.clamp(17, 161))
                .unwrap_or_else(|| (clamped_duration_secs * 16 + 1).clamp(17, 161));
            let mut body_map = serde_json::Map::new();
            body_map.insert("prompt".to_string(), json!(prompt));
            body_map.insert("negative_prompt".to_string(), json!(negative_prompt));
            body_map.insert("num_frames".to_string(), json!(num_frames));
            body_map.insert("frames_per_second".to_string(), json!(24));
            body_map.insert("resolution".to_string(), json!("720p"));
            body_map.insert("aspect_ratio".to_string(), json!(vid_ar));
            if let Some(s) = seed {
                body_map.insert("seed".to_string(), json!(s));
            }
            let body = Value::Object(body_map);
            let headers = vec![("Authorization", format!("Key {api_key}"))];
            let (status, val, text) = post_json_ssrf_checked(
                &submit_url,
                &headers,
                &body,
                Duration::from_secs(60),
                cancel_rx,
                allow_loopback,
            )
            .await?;
            if !status.is_success() {
                return Err(format!(
                    "fal.ai queue submit returned HTTP {}: {}",
                    status.as_u16(),
                    text.trim()
                ));
            }
            let status_url = val["status_url"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "fal.ai queue response did not include status_url.".to_string())?
                .to_string();
            let response_url = val["response_url"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "fal.ai queue response did not include response_url.".to_string())?
                .to_string();

            // Validate both status_url and response_url stay on the same origin as base_url
            // before sending `Authorization: Key ...` to them.
            validate_same_origin_url(base_url, &status_url)?;
            validate_same_origin_url(base_url, &response_url)?;

            let deadline = tokio::time::Instant::now() + VIDEO_TIMEOUT;
            let poll_interval = opts
                .video_poll_interval
                .unwrap_or(Duration::from_secs(2));

            loop {
                if *cancel_rx.borrow() {
                    return Err("Media generation was cancelled.".to_string());
                }
                if tokio::time::Instant::now() >= deadline {
                    return Err("Timed out waiting for fal.ai video generation.".to_string());
                }
                registry.set_state(job_id, "running", "Generating video on fal.ai");
                let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
                let (p_status, p_val, p_text) = get_json_ssrf_checked(
                    &status_url,
                    &headers,
                    remaining.min(Duration::from_secs(30)),
                    cancel_rx,
                    allow_loopback,
                )
                .await?;
                if !p_status.is_success() {
                    return Err(format!(
                        "fal.ai queue status returned HTTP {}: {}",
                        p_status.as_u16(),
                        p_text.trim()
                    ));
                }
                let st = p_val["status"]
                    .as_str()
                    .unwrap_or("")
                    .trim()
                    .to_ascii_uppercase();
                if st == "COMPLETED" {
                    break;
                }
                if matches!(st.as_str(), "FAILED" | "ERROR" | "CANCELLED") {
                    let detail = p_val["error"]
                        .as_str()
                        .or_else(|| p_val["detail"].as_str())
                        .unwrap_or("fal.ai video generation failed.");
                    return Err(detail.to_string());
                }
                // Explicitly handle IN_QUEUE and IN_PROGRESS by continuing to poll.
                if st == "IN_QUEUE" {
                    registry.set_state(job_id, "queued", "Queued on fal.ai");
                } else if st == "IN_PROGRESS" {
                    registry.set_state(job_id, "running", "Generating video on fal.ai");
                }

                tokio::select! {
                    _ = cancel_rx.changed() => {
                        if *cancel_rx.borrow() {
                            return Err("Media generation was cancelled.".to_string());
                        }
                    }
                    _ = tokio::time::sleep(poll_interval) => {}
                }
            }

            registry.set_state(job_id, "running", "Fetching fal.ai video result");
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            let (r_status, r_val, r_text) = get_json_ssrf_checked(
                &response_url,
                &headers,
                remaining.min(Duration::from_secs(30)),
                cancel_rx,
                allow_loopback,
            )
            .await?;
            if !r_status.is_success() {
                return Err(format!(
                    "fal.ai response fetch returned HTTP {}: {}",
                    r_status.as_u16(),
                    r_text.trim()
                ));
            }
            let video_url = r_val["video"]["url"]
                .as_str()
                .or_else(|| r_val["data"]["video"]["url"].as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "fal.ai response did not include video.url.".to_string())?;

            registry.set_state(job_id, "running", "Downloading generated video");
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            download_media_url_checked(
                video_url,
                ModelCategory::Video,
                MAX_VIDEO_BYTES,
                remaining.max(Duration::from_secs(10)),
                Some(cancel_rx),
                allow_loopback,
            )
            .await
        }
        SelectedProvider::OpenRouter {
            base_url,
            api_key,
            model,
        } => {
            registry.set_state(job_id, "running", "Generating image on OpenRouter");
            let url = format!("{}/api/v1/images/generations", base_url.trim_end_matches('/'));
            let body = json!({
                "model": model,
                "prompt": prompt,
                "resolution": "1K",
                "aspect_ratio": img_ar,
                "output_format": "png",
                "quality": "high",
                "n": 1,
            });
            let headers = vec![("Authorization", format!("Bearer {api_key}"))];
            let (status, val, text) = post_json_ssrf_checked(
                &url,
                &headers,
                &body,
                IMAGE_TIMEOUT,
                cancel_rx,
                allow_loopback,
            )
            .await?;
            if !status.is_success() {
                return Err(format!(
                    "OpenRouter image API returned HTTP {}: {}",
                    status.as_u16(),
                    text.trim()
                ));
            }
            if let Some(b64) = val["data"][0]["b64_json"].as_str() {
                decode_base64_or_data_url(b64, ModelCategory::Image)
            } else if let Some(img_url) = val["data"][0]["url"].as_str() {
                download_media_url_checked(
                    img_url,
                    ModelCategory::Image,
                    MAX_IMAGE_BYTES,
                    IMAGE_TIMEOUT,
                    Some(cancel_rx),
                    allow_loopback,
                )
                .await
            } else {
                Err("OpenRouter image response did not include data[0].b64_json or data[0].url.".to_string())
            }
        }
        SelectedProvider::Gemini {
            base_url,
            api_key,
            model,
        } => {
            registry.set_state(job_id, "running", "Generating image on Google Gemini");
            let url = format!(
                "{}/v1beta/interactions",
                base_url.trim_end_matches('/')
            );
            let body = json!({
                "model": model,
                "input": [{"type": "text", "text": prompt}],
            });
            let headers = vec![
                ("x-goog-api-key", api_key.clone()),
                ("Api-Revision", GEMINI_API_REVISION.to_string()),
            ];
            let (status, val, text) = post_json_ssrf_checked(
                &url,
                &headers,
                &body,
                IMAGE_TIMEOUT,
                cancel_rx,
                allow_loopback,
            )
            .await?;
            if !status.is_success() {
                return Err(format!(
                    "Gemini image API returned HTTP {}: {}",
                    status.as_u16(),
                    text.trim()
                ));
            }
            let b64 = val["output_image"]["data"]
                .as_str()
                .or_else(|| {
                    val["outputs"].as_array().and_then(|outputs| {
                        outputs.iter().find_map(|item| {
                            let is_img_type = item["type"].as_str() == Some("image")
                                || item["mime_type"]
                                    .as_str()
                                    .is_some_and(|m| m.starts_with("image/"));
                            if is_img_type {
                                if let Some(d) = item["data"].as_str() {
                                    return Some(d);
                                }
                            }
                            item["output_image"]["data"]
                                .as_str()
                                .or_else(|| item["image"]["data"].as_str())
                                .or_else(|| item["inlineData"]["data"].as_str())
                                .or_else(|| item["inline_data"]["data"].as_str())
                        })
                    })
                })
                .ok_or_else(|| {
                    "Gemini interactions response did not contain output_image.data or an image block in outputs."
                        .to_string()
                })?;
            decode_base64_or_data_url(b64, ModelCategory::Image)
        }
        SelectedProvider::OpenAiCompatible {
            base_url,
            api_key,
            model,
        } => {
            registry.set_state(job_id, "running", "Generating image on OpenAI-compatible API");
            let url = format!("{}/images/generations", base_url.trim_end_matches('/'));
            let body = json!({
                "model": model,
                "prompt": prompt,
                "n": 1,
                "size": size_str,
                "response_format": "b64_json",
            });
            let headers = vec![("Authorization", format!("Bearer {api_key}"))];
            let (status, val, text) = post_json_ssrf_checked(
                &url,
                &headers,
                &body,
                IMAGE_TIMEOUT,
                cancel_rx,
                allow_loopback,
            )
            .await?;
            if !status.is_success() {
                return Err(format!(
                    "OpenAI-compatible image API returned HTTP {}: {}",
                    status.as_u16(),
                    text.trim()
                ));
            }
            if let Some(b64) = val["data"][0]["b64_json"].as_str() {
                decode_base64_or_data_url(b64, ModelCategory::Image)
            } else if let Some(img_url) = val["data"][0]["url"].as_str() {
                download_media_url_checked(
                    img_url,
                    ModelCategory::Image,
                    MAX_IMAGE_BYTES,
                    IMAGE_TIMEOUT,
                    Some(cancel_rx),
                    allow_loopback,
                )
                .await
            } else {
                Err(
                    "OpenAI-compatible response did not include data[0].b64_json or data[0].url."
                        .to_string(),
                )
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_cloud_job_inner(
    provider: SelectedProvider,
    prompt: String,
    negative_prompt: String,
    steps: Option<u32>,
    seed: Option<u64>,
    req_width: Option<u32>,
    req_height: Option<u32>,
    req_length: Option<u32>,
    clamped_width: u32,
    clamped_height: u32,
    clamped_duration_secs: u32,
    workspace: PathBuf,
    registry: Arc<MediaJobRegistry>,
    job_id: String,
    mut cancel_rx: tokio::sync::watch::Receiver<bool>,
    opts: CloudMediaTestOptions,
) -> Result<(), String> {
    let secrets: Vec<String> = provider
        .secrets()
        .into_iter()
        .map(ToString::to_string)
        .collect();
    let secret_refs: Vec<&str> = secrets.iter().map(String::as_str).collect();

    let result = invoke_provider(
        &provider,
        &prompt,
        &negative_prompt,
        steps,
        seed,
        req_width,
        req_height,
        req_length,
        clamped_width,
        clamped_height,
        clamped_duration_secs,
        &registry,
        &job_id,
        &mut cancel_rx,
        &opts,
    )
    .await;

    if *cancel_rx.borrow() {
        registry.clear_active(&job_id);
        return Err("Media generation was cancelled.".to_string());
    }

    match result {
        Ok((bytes, ext)) => {
            let media_dir = workspace.join("media");
            if let Err(e) = tokio::fs::create_dir_all(&media_dir).await {
                let err = redact_secrets(
                    &format!("Could not create workspace media folder: {e}"),
                    &secret_refs,
                );
                registry.finish_failed(&job_id, err.clone());
                return Err(err);
            }
            let short_id = job_id.strip_prefix("media-").unwrap_or(&job_id);
            let filename = format!("cloud_{}_{}.{}", provider.id(), short_id, ext);
            let dest = media_dir.join(&filename);
            if let Err(e) = tokio::fs::write(&dest, &bytes).await {
                let err = redact_secrets(
                    &format!("Could not save generated cloud media to workspace: {e}"),
                    &secret_refs,
                );
                registry.finish_failed(&job_id, err.clone());
                return Err(err);
            }
            registry.finish_completed(
                &job_id,
                format!("media/{filename}"),
                filename,
                bytes.len() as u64,
            );
            Ok(())
        }
        Err(raw_err) => {
            let safe_err = redact_secrets(&raw_err, &secret_refs);
            registry.finish_failed(&job_id, safe_err.clone());
            Err(safe_err)
        }
    }
}

/// Execute a cloud image/video generation request with privacy enforcement,
/// human `ApprovalGate` gating for paid providers, SSRF checks, secret redaction,
/// free-provider failure fallback, and `MediaJobRegistry` lifecycle tracking.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn execute_cloud_media(
    home: &Path,
    approvals: &ApprovalGate,
    prefs: &LocalModelsPrefs,
    req: &MediaGenerateRequest,
    privacy: PrivacyLevel,
    workspace: PathBuf,
    registry: Arc<MediaJobRegistry>,
    wait_for_completion: bool,
) -> (StatusCode, Value) {
    execute_cloud_media_with(
        home,
        approvals,
        prefs,
        req,
        privacy,
        workspace,
        registry,
        wait_for_completion,
        CloudMediaTestOptions {
            allow_ambient_sources: !cfg!(test),
            ..Default::default()
        },
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn execute_cloud_media_with(
    home: &Path,
    approvals: &ApprovalGate,
    prefs: &LocalModelsPrefs,
    req: &MediaGenerateRequest,
    privacy: PrivacyLevel,
    workspace: PathBuf,
    registry: Arc<MediaJobRegistry>,
    wait_for_completion: bool,
    opts: CloudMediaTestOptions,
) -> (StatusCode, Value) {
    crate::local_models::release_reserved_local_media_job(&registry);
    // Hard security invariant 1: Private jobs NEVER go to any cloud provider.
    if privacy == PrivacyLevel::Private || req.private {
        return (
            StatusCode::CONFLICT,
            json!({
                "ok": false,
                "status": "blocked_privacy",
                "error": "This job is marked private, so OSminiAI will never send it to a cloud media provider.",
            }),
        );
    }

    // Hard security invariant 2: Sensitive prompts NEVER go to any cloud provider even for non-private agents.
    if let Some(kind) = prompt_contains_sensitive_data(&req.prompt) {
        return (
            StatusCode::CONFLICT,
            json!({
                "ok": false,
                "status": "blocked_privacy",
                "error": format!(
                    "This prompt appears to contain sensitive data ({kind}), so OSminiAI blocked it from cloud media providers."
                ),
            }),
        );
    }
    if prompt_contains_stored_secret(home, &req.prompt) {
        return (
            StatusCode::CONFLICT,
            json!({
                "ok": false,
                "status": "blocked_privacy",
                "error": "This prompt contains a saved OSminiAI secret, so OSminiAI blocked it from cloud media providers.",
            }),
        );
    }

    // Clamp dimensions / duration BEFORE estimating cost and send those exact clamped values.
    let (clamped_width, clamped_height, clamped_duration_secs) = match req.category {
        ModelCategory::Image => (
            clamp_cloud_image_dim(req.width),
            clamp_cloud_image_dim(req.height),
            0,
        ),
        ModelCategory::Video => (0, 0, clamp_cloud_video_duration_secs(req.duration_secs)),
        ModelCategory::Coding => {
            return (
                StatusCode::BAD_REQUEST,
                json!({
                    "ok": false,
                    "error": "Cloud media only supports image or video categories.",
                }),
            );
        }
    };

    let candidates = match select_provider_candidates(
        req.cloud_provider.as_deref(),
        req.category,
        home,
        prefs,
        &opts,
    ) {
        Ok(list) => list,
        Err(msg) => {
            return (
                StatusCode::BAD_REQUEST,
                json!({
                    "ok": false,
                    "status": "cloud_media_unavailable",
                    "error": msg,
                    "message": msg,
                }),
            );
        }
    };

    let session_id = req
        .session
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let mut prior_free_error: Option<(String, String)> = None;
    let total_candidates = candidates.len();

    for (idx, provider) in candidates.into_iter().enumerate() {
        let provider_id = provider.id().to_string();
        let model = provider.model().to_string();
        let estimated_cost = provider.estimated_cost_usd(clamped_duration_secs);
        let pricing_note = provider.pricing_note(clamped_duration_secs);
        let has_more_candidates = idx + 1 < total_candidates;

        // Paid approval gate: ALL non-free providers (including unconfirmed Cloudflare & unknown cost)
        // MUST pass through human ApprovalGate (`/api/approvals/{id}/decide`). Agents cannot self-approve.
        if !provider.is_free() {
            let binding_key = paid_cloud_media_binding_key(
                &provider_id,
                &model,
                req.category,
                &req.prompt,
                clamped_width,
                clamped_height,
                clamped_duration_secs,
                estimated_cost,
            );
            let cost_label = match estimated_cost {
                Some(c) => format!("estimated {}", format_usd(c)),
                None => "paid / unknown cost".to_string(),
            };
            let fallback_prefix = match &prior_free_error {
                Some((failed_id, err)) => format!(
                    "Free provider {failed_id} failed ({err}). Falling back to {provider_id}. "
                ),
                None => String::new(),
            };

            match approvals.check_and_consume_bound_approval("paid_cloud_media", &binding_key) {
                BoundApprovalCheck::Pending(existing_id) => {
                    return (
                        StatusCode::ACCEPTED,
                        json!({
                            "ok": false,
                            "status": "pending",
                            "needs_paid_approval": true,
                            "approval_id": existing_id,
                            "provider": provider_id,
                            "model": model,
                            "estimated_cost_usd": estimated_cost,
                            "pricing_note": pricing_note,
                            "message": format!(
                                "{fallback_prefix}Paid cloud media request {existing_id} is still waiting for your approval for {provider_id} ({model}, {cost_label}). Approve or deny it in Approvals (/api/approvals/{existing_id}/decide)."
                            ),
                        }),
                    );
                }
                BoundApprovalCheck::DeniedConsumed(denied_id) => {
                    discard_pending_paid_media_job(&denied_id);
                    return (
                        StatusCode::FORBIDDEN,
                        json!({
                            "ok": false,
                            "error": format!("Paid cloud media request {denied_id} was denied."),
                        }),
                    );
                }
                BoundApprovalCheck::ApprovedConsumed(consumed_id) => {
                    discard_pending_paid_media_job(&consumed_id);
                    // Single-use human approval already consumed; proceed to execute!
                }
                BoundApprovalCheck::None => {
                    if let Some((failed_id, failed_err)) = &prior_free_error {
                        if !req.paid_choice_confirmed {
                            return (
                                StatusCode::OK,
                                json!({
                                    "ok": false,
                                    "status": "needs_media_choice",
                                    "needs_media_choice": true,
                                    "free_provider_failed": failed_id,
                                    "free_provider_error": failed_err,
                                    "fallback_provider": provider_id,
                                    "estimated_cost_usd": estimated_cost,
                                    "message": format!(
                                        "Free provider {failed_id} failed ({failed_err}). Choose how to make this {}: use a ComfyUI workflow already on this PC, set it up on this PC, connect a free service, or use a paid online service ({provider_id}). Nothing paid happens until you choose it and approve it.",
                                        req.category.as_str()
                                    ),
                                }),
                            );
                        }
                    }
                    let summary = format!(
                        "Allow paid cloud {} via {} ({}, {})",
                        req.category.as_str(),
                        provider_id,
                        model,
                        cost_label
                    );
                    let detail = json!({
                        "binding_key": binding_key,
                        "provider": provider_id,
                        "model": model,
                        "category": req.category.as_str(),
                        "width": clamped_width,
                        "height": clamped_height,
                        "duration_secs": clamped_duration_secs,
                        "estimated_cost_usd": estimated_cost,
                        "pricing_note": pricing_note,
                        "agent_id": req.agent_id,
                    });
                    let approval_req = match approvals.enqueue_pending(
                        "paid_cloud_media",
                        &summary,
                        session_id,
                        detail,
                    ) {
                        Ok(r) => r,
                        Err(e) => {
                            return (
                                StatusCode::INTERNAL_SERVER_ERROR,
                                json!({
                                    "ok": false,
                                    "error": format!("Could not queue paid cloud media approval: {e}"),
                                }),
                            );
                        }
                    };
                    let mut req_for_resume = req.clone();
                    req_for_resume.cloud_provider = Some(provider_id.clone());
                    store_pending_paid_media_job(
                        approval_req.id.clone(),
                        PendingPaidMediaJob {
                            req: req_for_resume,
                            workspace: workspace.clone(),
                            agent_id: req.agent_id.clone(),
                            session: req.session.clone(),
                            binding_key,
                            test_opts: Some(opts.clone()),
                        },
                    );
                    return (
                        StatusCode::ACCEPTED,
                        json!({
                            "ok": false,
                            "status": "pending",
                            "needs_paid_approval": true,
                            "approval_id": approval_req.id,
                            "provider": provider_id,
                            "model": model,
                            "estimated_cost_usd": estimated_cost,
                            "pricing_note": pricing_note,
                            "message": format!(
                                "{fallback_prefix}Paid cloud media requires your approval before running {provider_id} ({model}, {cost_label}). Open Approvals or POST /api/approvals/{}/decide to allow or deny request {}. Once approved it will run automatically.",
                                approval_req.id, approval_req.id
                            ),
                        }),
                    );
                }
            }
        }

        if registry.is_busy() {
            return (
                StatusCode::CONFLICT,
                json!({
                    "ok": false,
                    "status": "media_busy",
                    "error": "Another image or video generation is already running. Wait for it to finish or cancel it first.",
                    "job": registry.status(),
                }),
            );
        }

        let model_label = format!("cloud:{provider_id}:{model}");
        let (job_id, cancel_rx) =
            match registry.try_begin(req.category, model_label.clone(), String::new()) {
                Ok(pair) => pair,
                Err(msg) => {
                    return (
                        StatusCode::CONFLICT,
                        json!({
                            "ok": false,
                            "status": "media_busy",
                            "error": msg,
                            "job": registry.status(),
                        }),
                    );
                }
            };
        registry.set_job_context(
            &job_id,
            home.to_path_buf(),
            req.agent_id.clone(),
            req.session.clone(),
        );

        let is_free_with_fallback = provider.is_free() && has_more_candidates;

        if wait_for_completion {
            if is_free_with_fallback {
                registry.set_suppress_agent_notify(&job_id, true);
            }
            let run_res = run_cloud_job_inner(
                provider,
                req.prompt.clone(),
                req.negative_prompt.clone(),
                req.steps,
                req.seed,
                req.width,
                req.height,
                req.length,
                clamped_width,
                clamped_height,
                clamped_duration_secs,
                workspace.clone(),
                Arc::clone(&registry),
                job_id,
                cancel_rx,
                opts.clone(),
            )
            .await;

            // If a free provider failed at runtime (e.g. Neuron quota exceeded or 5xx) and another
            // provider is configured, fall through to the next candidate (which still gates on ApprovalGate if paid).
            if let Err(err_msg) = run_res {
                let final_status = registry.status().status;
                if is_free_with_fallback && final_status != "cancelled" {
                    prior_free_error = Some((provider_id, err_msg));
                    continue;
                }
            }

            let final_job = registry.status();
            let ok = final_job.status == "completed";
            let status_code = if ok || final_job.status == "cancelled" {
                StatusCode::OK
            } else {
                StatusCode::BAD_GATEWAY
            };
            return (
                status_code,
                json!({
                    "ok": ok,
                    "status": final_job.status,
                    "job_id": final_job.job_id,
                    "provider": provider_id,
                    "model": model,
                    "model_id": model_label,
                    "category": req.category.as_str(),
                    "workspace_path": final_job.workspace_path,
                    "output_filename": final_job.output_filename,
                    "output_bytes": final_job.output_bytes,
                    "error": final_job.error,
                    "job": final_job,
                }),
            );
        }

        let reg_bg = Arc::clone(&registry);
        let job_id_bg = job_id.clone();
        let prompt_bg = req.prompt.clone();
        let negative_prompt_bg = req.negative_prompt.clone();
        let steps_bg = req.steps;
        let seed_bg = req.seed;
        let req_width_bg = req.width;
        let req_height_bg = req.height;
        let req_length_bg = req.length;
        let handle = tokio::spawn(async move {
            let _ = run_cloud_job_inner(
                provider,
                prompt_bg,
                negative_prompt_bg,
                steps_bg,
                seed_bg,
                req_width_bg,
                req_height_bg,
                req_length_bg,
                clamped_width,
                clamped_height,
                clamped_duration_secs,
                workspace,
                reg_bg,
                job_id_bg,
                cancel_rx,
                opts,
            )
            .await;
        });
        registry.set_abort_handle(&job_id, handle.abort_handle());

        let current_job = registry.status();
        let started_msg = format!(
            "Started generating {} via {} ({}, job {}). The finished file will be attached automatically when ready.",
            req.category.as_str(),
            provider_id,
            model,
            current_job.job_id
        );
        return (
            StatusCode::OK,
            json!({
                "ok": true,
                "status": current_job.status,
                "job_id": current_job.job_id,
                "message": started_msg,
                "provider": provider_id,
                "model": model,
                "model_id": model_label,
                "category": req.category.as_str(),
                "job": current_job,
            }),
        );
    }

    (
        StatusCode::BAD_GATEWAY,
        json!({
            "ok": false,
            "error": "All configured cloud media providers failed.",
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::approvals::ApprovalDecision;
    use axum::{
        extract::Path as AxPath,
        http::HeaderMap,
        routing::{get, post},
        Json, Router,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::net::TcpListener;

    const VALID_PNG: &[u8] = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDRfake-png-body";
    const VALID_MP4: &[u8] = b"\x00\x00\x00\x18ftypmp42\x00\x00\x00\x00mp42isomfake-mp4";

    fn reject_extra_keys(body: &Value, allowed: &[&str]) -> Result<(), (StatusCode, Json<Value>)> {
        let Some(map) = body.as_object() else {
            return Err((
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": "request body must be a JSON object" })),
            ));
        };
        for key in map.keys() {
            if !allowed.iter().any(|a| a == key) {
                return Err((
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "error": format!("undocumented key '{key}' rejected") })),
                ));
            }
        }
        Ok(())
    }

    fn sample_req(category: ModelCategory, prompt: &str) -> MediaGenerateRequest {
        MediaGenerateRequest {
            paid_choice_confirmed: false,
            category,
            prompt: prompt.to_string(),
            negative_prompt: String::new(),
            model_id: None,
            width: None,
            height: None,
            length: None,
            duration_secs: None,
            steps: None,
            seed: None,
            private: false,
            privacy: Some(PrivacyLevel::Public),
            override_mode: None,
            free_cloud_available: false,
            paid_cloud_available: false,
            hardware: None,
            session: Some("test-session".to_string()),
            agent_id: None,
            custom_workflow: None,
            custom_workflow_path: None,
            prompt_node_id: None,
            prompt_input_key: None,
            negative_node_id: None,
            negative_input_key: None,
            seed_node_id: None,
            seed_input_key: None,
            cloud_provider: None,
        }
    }

    #[tokio::test]
    async fn cloudflare_requires_free_plan_confirmation_and_stores_keys_only_in_secret_store() {
        let png_b64 = base64::engine::general_purpose::STANDARD.encode(VALID_PNG);
        let png_b64_c = png_b64.clone();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let app = Router::new().route(
            "/client/v4/accounts/{acct}/ai/run/@cf/black-forest-labs/flux-1-schnell",
            post(
                move |AxPath(acct): AxPath<String>, headers: HeaderMap, Json(body): Json<Value>| {
                    let b64 = png_b64_c.clone();
                    async move {
                        if let Err(err) = reject_extra_keys(&body, &["prompt", "steps", "seed"]) {
                            return err;
                        }
                        if acct != "acct-123"
                            || headers.get("authorization").and_then(|v| v.to_str().ok())
                                != Some("Bearer cf-secret-token")
                        {
                            return (
                                StatusCode::UNAUTHORIZED,
                                Json(json!({ "error": "bad auth" })),
                            );
                        }
                        let Some(steps) = body["steps"].as_u64() else {
                            return (
                                StatusCode::BAD_REQUEST,
                                Json(json!({ "error": "steps required" })),
                            );
                        };
                        if !(1..=8).contains(&steps) {
                            return (
                                StatusCode::BAD_REQUEST,
                                Json(json!({ "error": "steps must be 1..=8" })),
                            );
                        }
                        (
                            StatusCode::OK,
                            Json(json!({
                                "success": true,
                                "result": { "image": b64 }
                            })),
                        )
                    }
                },
            ),
        );
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let tmp = tempfile::tempdir().unwrap();
        let workspace = tmp.path().join("ws");
        std::fs::create_dir_all(&workspace).unwrap();
        let approvals = ApprovalGate::new(tmp.path().to_path_buf());

        // Save config via update_cloud_media_config (without confirming Workers Free).
        update_cloud_media_config(
            tmp.path(),
            CloudMediaConfigUpdate {
                cloudflare_account_id: Some("acct-123".to_string()),
                cloudflare_api_token: Some("cf-secret-token".to_string()),
                ..Default::default()
            },
        )
        .unwrap();

        // API key MUST NOT appear in local-models.json!
        let prefs_raw = std::fs::read_to_string(tmp.path().join("local-models.json")).unwrap();
        assert!(
            !prefs_raw.contains("cf-secret-token"),
            "API token must NEVER be saved in local-models.json: {prefs_raw}"
        );
        // Secret store MUST redact it automatically.
        let store = crate::secrets::Store::load(tmp.path()).unwrap();
        assert_eq!(store.text("token=cf-secret-token"), "token=[REDACTED]");

        let prefs = load_prefs(tmp.path());
        assert!(!prefs.cloud_media.cloudflare_free_plan_confirmed);

        // Unconfirmed Cloudflare MUST be treated as PAID and gate on ApprovalGate!
        let mut req = sample_req(ModelCategory::Image, "a blue ceramic mug");
        req.width = Some(2048);
        req.height = Some(100);
        req.steps = Some(12); // must be clamped to 8 and sent as "steps", NOT "num_steps"
        req.seed = Some(42);
        let opts = CloudMediaTestOptions {
            cloudflare_base: Some(format!("http://{addr}")),
            allow_loopback_for_test: true,
            allow_ambient_sources: false,
            ..Default::default()
        };
        let (st_unconfirmed, body_unconfirmed) = execute_cloud_media_with(
            tmp.path(),
            &approvals,
            &prefs,
            &req,
            PrivacyLevel::Public,
            workspace.clone(),
            MediaJobRegistry::new(),
            true,
            opts.clone(),
        )
        .await;
        assert_eq!(st_unconfirmed, StatusCode::ACCEPTED);
        assert_eq!(body_unconfirmed["needs_paid_approval"], true);
        assert_eq!(
            body_unconfirmed["pricing_note"],
            CLOUDFLARE_UNCONFIRMED_PRICING_NOTE
        );

        // Confirm Workers Free -> now succeeds without approval and writes valid PNG!
        update_cloud_media_config(
            tmp.path(),
            CloudMediaConfigUpdate {
                cloudflare_free_plan_confirmed: Some(true),
                ..Default::default()
            },
        )
        .unwrap();
        let prefs_free = load_prefs(tmp.path());
        assert!(prefs_free.cloud_media.cloudflare_free_plan_confirmed);

        let reg = MediaJobRegistry::new();
        let (st, body) = execute_cloud_media_with(
            tmp.path(),
            &approvals,
            &prefs_free,
            &req,
            PrivacyLevel::Public,
            workspace.clone(),
            Arc::clone(&reg),
            true,
            opts,
        )
        .await;

        assert_eq!(st, StatusCode::OK, "body={body}");
        assert_eq!(body["ok"], true);
        assert_eq!(body["provider"], "cloudflare_workers_ai");
        let rel = body["workspace_path"].as_str().unwrap();
        assert!(rel.starts_with("media/cloud_cloudflare_workers_ai_"));
        assert!(rel.ends_with(".png"));
        let saved = std::fs::read(workspace.join(rel)).unwrap();
        assert_eq!(saved, VALID_PNG);
        assert_eq!(reg.status().status, "completed");

        server.abort();
    }

    #[tokio::test]
    async fn paid_providers_require_human_approval_gate_single_use_and_support_fal_and_openrouter_images_api() {
        let png_b64 = base64::engine::general_purpose::STANDARD.encode(VALID_PNG);

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base = format!("http://{addr}");
        let video_dl_url = format!("{base}/downloads/clip.mp4");
        let xai_hits = Arc::new(AtomicUsize::new(0));
        let xai_hits_img = Arc::clone(&xai_hits);
        let xai_poll_count = Arc::new(AtomicUsize::new(0));
        let xai_poll_c = Arc::clone(&xai_poll_count);
        let fal_poll_count = Arc::new(AtomicUsize::new(0));
        let fal_poll_c = Arc::clone(&fal_poll_count);

        let png_b64_xai = png_b64.clone();
        let png_b64_or = png_b64.clone();
        let png_b64_oai = png_b64.clone();
        let video_dl_xai = video_dl_url.clone();
        let video_dl_fal = video_dl_url.clone();
        let fal_status_url = format!("{base}/fal-queue/requests/fal-req-7/status");
        let fal_response_url = format!("{base}/fal-queue/requests/fal-req-7");

        let app = Router::new()
            .route(
                "/v1/images/generations",
                post(move |Json(body): Json<Value>| {
                    let b64 = png_b64_xai.clone();
                    let hits = Arc::clone(&xai_hits_img);
                    async move {
                        if let Err(err) = reject_extra_keys(
                            &body,
                            &["model", "prompt", "aspect_ratio", "resolution", "response_format"],
                        ) {
                            return err;
                        }
                        if body["model"] != XAI_DEFAULT_IMAGE_MODEL
                            || !matches!(
                                body["aspect_ratio"].as_str(),
                                Some("1:1" | "16:9" | "9:16" | "4:3" | "3:4")
                            )
                            || body["resolution"] != "1k"
                            || body["response_format"] != "b64_json"
                        {
                            return (
                                StatusCode::BAD_REQUEST,
                                Json(json!({ "error": format!("invalid xAI image payload: {body}") })),
                            );
                        }
                        hits.fetch_add(1, Ordering::SeqCst);
                        (
                            StatusCode::OK,
                            Json(json!({ "data": [{ "b64_json": b64 }] })),
                        )
                    }
                }),
            )
            .route(
                "/v1/videos/generations",
                post(|Json(body): Json<Value>| async move {
                    if let Err(err) = reject_extra_keys(
                        &body,
                        &["model", "prompt", "duration", "aspect_ratio", "resolution"],
                    ) {
                        return err;
                    }
                    // Clamped duration (20 -> 10) must be sent to xAI!
                    if body["model"] != XAI_DEFAULT_VIDEO_MODEL
                        || body["duration"] != 10
                        || !matches!(body["aspect_ratio"].as_str(), Some("16:9" | "9:16" | "1:1"))
                        || body["resolution"] != "480p"
                    {
                        return (
                            StatusCode::BAD_REQUEST,
                            Json(json!({ "error": format!("invalid xAI video payload: {body}") })),
                        );
                    }
                    (StatusCode::OK, Json(json!({ "request_id": "vid-req-99" })))
                }),
            )
            .route(
                "/v1/videos/{id}",
                get(move |AxPath(id): AxPath<String>| {
                    let polls = Arc::clone(&xai_poll_c);
                    let dl = video_dl_xai.clone();
                    async move {
                        assert_eq!(id, "vid-req-99");
                        let n = polls.fetch_add(1, Ordering::SeqCst);
                        if n == 0 {
                            Json(json!({ "status": "pending" }))
                        } else {
                            Json(json!({ "status": "done", "video": { "url": dl } }))
                        }
                    }
                }),
            )
            .route(
                "/fal-ai/wan/v2.2-5b/text-to-video",
                post(move |headers: HeaderMap, Json(body): Json<Value>| {
                    let s_url = fal_status_url.clone();
                    let r_url = fal_response_url.clone();
                    async move {
                        if let Err(err) = reject_extra_keys(
                            &body,
                            &[
                                "prompt",
                                "negative_prompt",
                                "num_frames",
                                "frames_per_second",
                                "resolution",
                                "aspect_ratio",
                                "seed",
                            ],
                        ) {
                            return err;
                        }
                        if headers.get("authorization").and_then(|v| v.to_str().ok())
                            != Some("Key fal-test-secret-key")
                        {
                            return (
                                StatusCode::UNAUTHORIZED,
                                Json(json!({ "error": "bad fal key" })),
                            );
                        }
                        if body["prompt"] != "waves at sunset"
                            || body["num_frames"] != 81
                            || body["frames_per_second"] != 24
                            || body["resolution"] != "720p"
                            || !matches!(body["aspect_ratio"].as_str(), Some("16:9" | "9:16" | "1:1"))
                        {
                            return (
                                StatusCode::BAD_REQUEST,
                                Json(json!({ "error": format!("invalid fal payload: {body}") })),
                            );
                        }
                        (
                            StatusCode::OK,
                            Json(json!({
                                "request_id": "fal-req-7",
                                "status_url": s_url,
                                "response_url": r_url
                            })),
                        )
                    }
                }),
            )
            .route(
                "/fal-queue/requests/fal-req-7/status",
                get(move |headers: HeaderMap| {
                    let polls = Arc::clone(&fal_poll_c);
                    async move {
                        assert_eq!(
                            headers.get("authorization").and_then(|v| v.to_str().ok()),
                            Some("Key fal-test-secret-key")
                        );
                        let n = polls.fetch_add(1, Ordering::SeqCst);
                        if n == 0 {
                            Json(json!({ "status": "IN_QUEUE" }))
                        } else if n == 1 {
                            Json(json!({ "status": "IN_PROGRESS" }))
                        } else {
                            Json(json!({ "status": "COMPLETED" }))
                        }
                    }
                }),
            )
            .route(
                "/fal-queue/requests/fal-req-7",
                get(move |headers: HeaderMap| {
                    let dl = video_dl_fal.clone();
                    async move {
                        assert_eq!(
                            headers.get("authorization").and_then(|v| v.to_str().ok()),
                            Some("Key fal-test-secret-key")
                        );
                        Json(json!({ "video": { "url": dl } }))
                    }
                }),
            )
            .route("/downloads/clip.mp4", get(|| async { VALID_MP4 }))
            .route(
                "/api/v1/images/generations",
                post(move |Json(body): Json<Value>| {
                    let b64 = png_b64_or.clone();
                    async move {
                        if let Err(err) = reject_extra_keys(
                            &body,
                            &[
                                "model",
                                "prompt",
                                "resolution",
                                "aspect_ratio",
                                "output_format",
                                "quality",
                                "n",
                            ],
                        ) {
                            return err;
                        }
                        if body["model"] != OPENROUTER_DEFAULT_MODEL
                            || body["resolution"] != "1K"
                            || !matches!(
                                body["aspect_ratio"].as_str(),
                                Some("1:1" | "16:9" | "9:16" | "4:3" | "3:4")
                            )
                            || body["output_format"] != "png"
                            || body["quality"] != "high"
                            || body["n"] != 1
                        {
                            return (
                                StatusCode::BAD_REQUEST,
                                Json(json!({ "error": format!("invalid openrouter payload: {body}") })),
                            );
                        }
                        (
                            StatusCode::OK,
                            Json(json!({ "data": [{ "b64_json": b64 }] })),
                        )
                    }
                }),
            )
            .route(
                "/oai/images/generations",
                post(move || {
                    let b64 = png_b64_oai.clone();
                    async move { Json(json!({ "data": [{ "b64_json": b64 }] })) }
                }),
            );

        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let tmp = tempfile::tempdir().unwrap();
        let workspace = tmp.path().join("ws");
        std::fs::create_dir_all(&workspace).unwrap();
        let approvals = ApprovalGate::new(tmp.path().to_path_buf());

        save_cloud_media_secret(tmp.path(), "XAI_API_KEY", Some("xai-test-key-secret")).unwrap();
        save_cloud_media_secret(tmp.path(), "FAL_KEY", Some("fal-test-secret-key")).unwrap();
        save_cloud_media_secret(tmp.path(), "OPENROUTER_API_KEY", Some("or-test-key-secret"))
            .unwrap();
        save_cloud_media_secret(
            tmp.path(),
            "OPENAI_COMPATIBLE_API_KEY",
            Some("oai-test-key-secret"),
        )
        .unwrap();

        let mut prefs = LocalModelsPrefs::default();
        prefs.cloud_media.openai_compatible_base_url = Some(format!("{base}/oai"));
        prefs.cloud_media.openai_compatible_model = Some("custom-img-1".to_string());

        let opts = CloudMediaTestOptions {
            xai_base: Some(base.clone()),
            fal_base: Some(base.clone()),
            openrouter_base: Some(base.clone()),
            allow_loopback_for_test: true,
            video_poll_interval: Some(Duration::from_millis(10)),
            allow_ambient_sources: false,
            ..Default::default()
        };

        // 1. xAI image: pending -> duplicate call returns same pending id -> human Allow -> executes once -> second call needs fresh approval!
        let mut req_xai = sample_req(ModelCategory::Image, "sunset over mountains");
        req_xai.cloud_provider = Some("xai".to_string());
        let (st1, body1) = execute_cloud_media_with(
            tmp.path(),
            &approvals,
            &prefs,
            &req_xai,
            PrivacyLevel::Public,
            workspace.clone(),
            MediaJobRegistry::new(),
            true,
            opts.clone(),
        )
        .await;
        assert_eq!(st1, StatusCode::ACCEPTED);
        assert_eq!(body1["ok"], false);
        assert_eq!(body1["status"], "pending");
        assert_eq!(body1["needs_paid_approval"], true);
        assert_eq!(body1["provider"], "xai");
        assert_eq!(body1["model"], XAI_DEFAULT_IMAGE_MODEL);
        assert_eq!(body1["estimated_cost_usd"], XAI_IMAGE_COST_USD);
        assert!(body1.get("approval_token").is_none(), "must NOT return self-approval token");
        assert_eq!(xai_hits.load(Ordering::SeqCst), 0);
        let approval_id = body1["approval_id"].as_str().unwrap().to_string();

        // Calling again without human approval stays pending with the SAME approval_id (no self-approval!).
        let (st_dup, body_dup) = execute_cloud_media_with(
            tmp.path(),
            &approvals,
            &prefs,
            &req_xai,
            PrivacyLevel::Public,
            workspace.clone(),
            MediaJobRegistry::new(),
            true,
            opts.clone(),
        )
        .await;
        assert_eq!(st_dup, StatusCode::ACCEPTED);
        assert_eq!(body_dup["approval_id"], approval_id);
        assert_eq!(xai_hits.load(Ordering::SeqCst), 0);

        // Human approves via ApprovalGate::decide!
        approvals
            .decide(&approval_id, ApprovalDecision::Allow)
            .unwrap();

        let (st2, body2) = execute_cloud_media_with(
            tmp.path(),
            &approvals,
            &prefs,
            &req_xai,
            PrivacyLevel::Public,
            workspace.clone(),
            MediaJobRegistry::new(),
            true,
            opts.clone(),
        )
        .await;
        assert_eq!(st2, StatusCode::OK, "body2={body2}");
        assert_eq!(body2["ok"], true);
        assert_eq!(xai_hits.load(Ordering::SeqCst), 1);
        let rel = body2["workspace_path"].as_str().unwrap();
        assert_eq!(std::fs::read(workspace.join(rel)).unwrap(), VALID_PNG);

        // Re-running after single-use approval was consumed MUST require a FRESH human approval!
        let (st3, body3) = execute_cloud_media_with(
            tmp.path(),
            &approvals,
            &prefs,
            &req_xai,
            PrivacyLevel::Public,
            workspace.clone(),
            MediaJobRegistry::new(),
            true,
            opts.clone(),
        )
        .await;
        assert_eq!(st3, StatusCode::ACCEPTED);
        assert_eq!(body3["needs_paid_approval"], true);
        let fresh_id = body3["approval_id"].as_str().unwrap().to_string();
        assert_ne!(fresh_id, approval_id);
        assert_eq!(xai_hits.load(Ordering::SeqCst), 1);

        // Human denies the fresh request -> 403 Forbidden.
        approvals.decide(&fresh_id, ApprovalDecision::Deny).unwrap();
        let (st_deny, body_deny) = execute_cloud_media_with(
            tmp.path(),
            &approvals,
            &prefs,
            &req_xai,
            PrivacyLevel::Public,
            workspace.clone(),
            MediaJobRegistry::new(),
            true,
            opts.clone(),
        )
        .await;
        assert_eq!(st_deny, StatusCode::FORBIDDEN);
        assert!(body_deny["error"].as_str().unwrap().contains("denied"));

        // 2. xAI video with clamped duration (20s -> 10s -> $0.20) -> human Allow -> poll -> download MP4.
        let mut req_vid = sample_req(ModelCategory::Video, "gentle ocean waves");
        req_vid.cloud_provider = Some("xai".to_string());
        req_vid.duration_secs = Some(20);
        let (vst1, vbody1) = execute_cloud_media_with(
            tmp.path(),
            &approvals,
            &prefs,
            &req_vid,
            PrivacyLevel::Public,
            workspace.clone(),
            MediaJobRegistry::new(),
            true,
            opts.clone(),
        )
        .await;
        assert_eq!(vst1, StatusCode::ACCEPTED);
        assert_eq!(vbody1["estimated_cost_usd"], 0.20);
        let vid_appr = vbody1["approval_id"].as_str().unwrap().to_string();
        approvals.decide(&vid_appr, ApprovalDecision::Allow).unwrap();
        let (vst2, vbody2) = execute_cloud_media_with(
            tmp.path(),
            &approvals,
            &prefs,
            &req_vid,
            PrivacyLevel::Public,
            workspace.clone(),
            MediaJobRegistry::new(),
            true,
            opts.clone(),
        )
        .await;
        assert_eq!(vst2, StatusCode::OK, "vbody2={vbody2}");
        assert_eq!(vbody2["ok"], true);
        let vrel = vbody2["workspace_path"].as_str().unwrap();
        assert!(vrel.ends_with(".mp4"));
        assert_eq!(std::fs::read(workspace.join(vrel)).unwrap(), VALID_MP4);

        // 3. fal.ai paid video: flat $0.15 -> human Allow -> queue submit -> poll IN_QUEUE/IN_PROGRESS/COMPLETED -> fetch response -> MP4.
        let mut req_fal = sample_req(ModelCategory::Video, "waves at sunset");
        req_fal.cloud_provider = Some("fal".to_string());
        let (fst1, fbody1) = execute_cloud_media_with(
            tmp.path(),
            &approvals,
            &prefs,
            &req_fal,
            PrivacyLevel::Public,
            workspace.clone(),
            MediaJobRegistry::new(),
            true,
            opts.clone(),
        )
        .await;
        assert_eq!(fst1, StatusCode::ACCEPTED);
        assert_eq!(fbody1["provider"], "fal");
        assert_eq!(fbody1["model"], FAL_DEFAULT_VIDEO_MODEL);
        assert_eq!(fbody1["estimated_cost_usd"], 0.15);
        let fal_appr = fbody1["approval_id"].as_str().unwrap().to_string();
        approvals.decide(&fal_appr, ApprovalDecision::Allow).unwrap();
        let (fst2, fbody2) = execute_cloud_media_with(
            tmp.path(),
            &approvals,
            &prefs,
            &req_fal,
            PrivacyLevel::Public,
            workspace.clone(),
            MediaJobRegistry::new(),
            true,
            opts.clone(),
        )
        .await;
        assert_eq!(fst2, StatusCode::OK, "fbody2={fbody2}");
        assert_eq!(fbody2["ok"], true);
        assert_eq!(fbody2["provider"], "fal");
        let frel = fbody2["workspace_path"].as_str().unwrap();
        assert!(frel.ends_with(".mp4"));
        assert_eq!(std::fs::read(workspace.join(frel)).unwrap(), VALID_MP4);

        // 4. OpenRouter dedicated Image API (/api/v1/images/generations, black-forest-labs/flux-3-1-image, $0.0225).
        let mut req_or = sample_req(ModelCategory::Image, "neon robot");
        req_or.cloud_provider = Some("openrouter".to_string());
        let (ost1, obody1) = execute_cloud_media_with(
            tmp.path(),
            &approvals,
            &prefs,
            &req_or,
            PrivacyLevel::Public,
            workspace.clone(),
            MediaJobRegistry::new(),
            true,
            opts.clone(),
        )
        .await;
        assert_eq!(ost1, StatusCode::ACCEPTED);
        assert_eq!(obody1["model"], OPENROUTER_DEFAULT_MODEL);
        assert_eq!(obody1["estimated_cost_usd"], 0.0225);
        let or_appr = obody1["approval_id"].as_str().unwrap().to_string();
        approvals.decide(&or_appr, ApprovalDecision::Allow).unwrap();
        let (ost2, obody2) = execute_cloud_media_with(
            tmp.path(),
            &approvals,
            &prefs,
            &req_or,
            PrivacyLevel::Public,
            workspace.clone(),
            MediaJobRegistry::new(),
            true,
            opts.clone(),
        )
        .await;
        assert_eq!(ost2, StatusCode::OK, "obody2={obody2}");
        assert_eq!(obody2["ok"], true);

        // 5. OpenAI-compatible image: estimated_cost_usd is null ("paid / unknown cost").
        let mut req_oai = sample_req(ModelCategory::Image, "retro spaceship");
        req_oai.cloud_provider = Some("openai_compatible".to_string());
        let (cst1, cbody1) = execute_cloud_media_with(
            tmp.path(),
            &approvals,
            &prefs,
            &req_oai,
            PrivacyLevel::Public,
            workspace.clone(),
            MediaJobRegistry::new(),
            true,
            opts.clone(),
        )
        .await;
        assert_eq!(cst1, StatusCode::ACCEPTED);
        assert!(cbody1["estimated_cost_usd"].is_null());
        assert!(cbody1["message"]
            .as_str()
            .unwrap()
            .contains("paid / unknown cost"));
        let oai_appr = cbody1["approval_id"].as_str().unwrap().to_string();
        approvals.decide(&oai_appr, ApprovalDecision::Allow).unwrap();
        let (cst2, cbody2) = execute_cloud_media_with(
            tmp.path(),
            &approvals,
            &prefs,
            &req_oai,
            PrivacyLevel::Public,
            workspace,
            MediaJobRegistry::new(),
            true,
            opts,
        )
        .await;
        assert_eq!(cst2, StatusCode::OK, "cbody2={cbody2}");
        assert_eq!(cbody2["ok"], true);

        server.abort();
    }

    #[tokio::test]
    async fn free_provider_runtime_failure_falls_back_to_next_provider_with_approval_gate() {
        let png_b64 = base64::engine::general_purpose::STANDARD.encode(VALID_PNG);
        let png_b64_xai = png_b64.clone();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let app = Router::new()
            .route(
                "/client/v4/accounts/{acct}/ai/run/@cf/black-forest-labs/flux-1-schnell",
                post(|| async {
                    (
                        StatusCode::TOO_MANY_REQUESTS,
                        "Daily 10,000 Neurons quota exceeded",
                    )
                }),
            )
            .route(
                "/v1/images/generations",
                post(move || {
                    let b64 = png_b64_xai.clone();
                    async move { Json(json!({ "data": [{ "b64_json": b64 }] })) }
                }),
            );
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let tmp = tempfile::tempdir().unwrap();
        let workspace = tmp.path().join("ws");
        std::fs::create_dir_all(&workspace).unwrap();
        let approvals = ApprovalGate::new(tmp.path().to_path_buf());

        update_cloud_media_config(
            tmp.path(),
            CloudMediaConfigUpdate {
                cloudflare_account_id: Some("acct-quota".to_string()),
                cloudflare_api_token: Some("cf-tok-secret".to_string()),
                cloudflare_free_plan_confirmed: Some(true),
                xai_api_key: Some("xai-fallback-secret".to_string()),
                ..Default::default()
            },
        )
        .unwrap();
        let prefs = load_prefs(tmp.path());
        let req = sample_req(ModelCategory::Image, "a forest waterfall");
        let opts = CloudMediaTestOptions {
            cloudflare_base: Some(format!("http://{addr}")),
            xai_base: Some(format!("http://{addr}")),
            allow_loopback_for_test: true,
            allow_ambient_sources: false,
            ..Default::default()
        };

        // Attempt 1: Cloudflare 429s -> falls through to xAI -> shows choice card first (0 approvals queued)!
        let (st0, body0) = execute_cloud_media_with(
            tmp.path(),
            &approvals,
            &prefs,
            &req,
            PrivacyLevel::Public,
            workspace.clone(),
            MediaJobRegistry::new(),
            true,
            opts.clone(),
        )
        .await;
        assert_eq!(st0, StatusCode::OK, "body0={body0}");
        assert_eq!(body0["status"], "needs_media_choice");
        assert_eq!(body0["needs_media_choice"], true);
        assert_eq!(body0["fallback_provider"], "xai");
        assert!(approvals.pending().is_empty(), "must not queue paid approval before user picks paid");

        // Attempt 2: User picks paid on the choice card (paid_choice_confirmed: true) -> gates on ApprovalGate (202)!
        let mut req_paid = req.clone();
        req_paid.paid_choice_confirmed = true;
        let (st1, body1) = execute_cloud_media_with(
            tmp.path(),
            &approvals,
            &prefs,
            &req_paid,
            PrivacyLevel::Public,
            workspace.clone(),
            MediaJobRegistry::new(),
            true,
            opts.clone(),
        )
        .await;
        assert_eq!(st1, StatusCode::ACCEPTED, "body1={body1}");
        assert_eq!(body1["needs_paid_approval"], true);
        assert_eq!(body1["provider"], "xai");
        let approval_id = body1["approval_id"].as_str().unwrap().to_string();

        // Human approves xAI fallback -> retry falls through from 429 Cloudflare to approved xAI -> 200 OK!
        approvals
            .decide(&approval_id, ApprovalDecision::Allow)
            .unwrap();
        let (st2, body2) = execute_cloud_media_with(
            tmp.path(),
            &approvals,
            &prefs,
            &req,
            PrivacyLevel::Public,
            workspace.clone(),
            MediaJobRegistry::new(),
            true,
            opts,
        )
        .await;
        assert_eq!(st2, StatusCode::OK, "body2={body2}");
        assert_eq!(body2["ok"], true);
        assert_eq!(body2["provider"], "xai");

        server.abort();
    }

    #[tokio::test]
    async fn sensitive_prompts_are_blocked_from_cloud_even_for_non_private_requests() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let approvals = ApprovalGate::new(tmp.path().to_path_buf());
        let prefs = LocalModelsPrefs::default();

        for sensitive_prompt in [
            "draw a badge with my key sk-proj-1234567890abcdef1234567890",
            "render ghp_1234567890abcdef1234567890abcdef1234 as neon text",
            "poster containing -----BEGIN PRIVATE KEY----- MIIEvgIBADANBg",
            "id card showing SSN 123-45-6789",
        ] {
            assert!(
                prompt_contains_sensitive_data(sensitive_prompt).is_some(),
                "expected sensitive detection for: {sensitive_prompt}"
            );
            let req = sample_req(ModelCategory::Image, sensitive_prompt);
            let (st, body) = execute_cloud_media_with(
                tmp.path(),
                &approvals,
                &prefs,
                &req,
                PrivacyLevel::Public,
                ws.clone(),
                MediaJobRegistry::new(),
                true,
                CloudMediaTestOptions::default(),
            )
            .await;
            assert_eq!(st, StatusCode::CONFLICT);
            assert_eq!(body["status"], "blocked_privacy");
        }

        // Benign prompts must NOT trigger false positives.
        assert!(prompt_contains_sensitive_data("a red apple on a wooden table").is_none());
        assert!(prompt_contains_sensitive_data("a skyscraper at sunset in 1920-style art").is_none());
    }

    #[tokio::test]
    async fn ssrf_ipv4_mapped_ipv6_size_limit_magic_bytes_and_key_redaction_enforced() {
        // 1. SSRF blocks IPv4-mapped IPv6, metadata, loopback, RFC1918, and non-HTTPS.
        for mapped in [
            "::ffff:127.0.0.1",
            "::ffff:169.254.169.254",
            "::ffff:10.0.0.1",
        ] {
            let ip: IpAddr = mapped.parse().unwrap();
            assert!(
                is_disallowed_ip(ip),
                "IPv4-mapped IPv6 {mapped} must be disallowed"
            );
        }

        for bad_url in [
            "https://[::ffff:127.0.0.1]/local.png",
            "https://[::ffff:169.254.169.254]/latest/meta-data/",
            "https://[::ffff:10.0.0.1]/internal.png",
            "http://169.254.169.254/latest/meta-data/",
            "https://169.254.169.254/latest/meta-data/",
            "http://127.0.0.1:8188/view",
            "https://127.0.0.1/image.png",
            "http://10.0.0.1/internal.png",
            "https://10.0.0.1/internal.png",
            "https://192.168.1.1/secret.png",
            "https://172.16.0.5/secret.png",
            "https://100.64.0.1/cgnat.png",
            "https://[::1]/local.png",
            "http://example.com/non-https.png",
        ] {
            let err = validate_outbound_url_ssrf(bad_url, false).await.unwrap_err();
            assert!(!err.is_empty(), "expected SSRF rejection for {bad_url}");
        }

        // 2. Size limit & invalid magic bytes rejected on download.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let secret = "super-secret-api-key-987654321";
        let secret_echo = secret.to_string();
        let app = Router::new()
            .route(
                "/bad-magic",
                get(|| async { b"<html>not an image</html>".to_vec() }),
            )
            .route("/too-big", get(|| async { vec![0x89u8; 4096] }))
            .route(
                "/echo-secret-error/client/v4/accounts/{acct}/ai/run/@cf/black-forest-labs/flux-1-schnell",
                post(move || {
                    let s = secret_echo.clone();
                    async move {
                        (
                            StatusCode::UNAUTHORIZED,
                            format!("Invalid token Bearer {s} and raw {s}"),
                        )
                    }
                }),
            );
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let bad_magic = download_media_url_checked(
            &format!("http://{addr}/bad-magic"),
            ModelCategory::Image,
            1024 * 1024,
            Duration::from_secs(5),
            None,
            true,
        )
        .await;
        assert!(bad_magic.is_err());
        assert!(bad_magic.unwrap_err().contains("magic-byte"));

        let too_big = download_media_url_checked(
            &format!("http://{addr}/too-big"),
            ModelCategory::Image,
            1024,
            Duration::from_secs(5),
            None,
            true,
        )
        .await;
        assert!(too_big.is_err());
        assert!(too_big.unwrap_err().contains("maximum allowed size"));

        // 3. Keys are NEVER present in error messages, status JSON, or provider catalog JSON.
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let approvals = ApprovalGate::new(tmp.path().to_path_buf());
        update_cloud_media_config(
            tmp.path(),
            CloudMediaConfigUpdate {
                cloudflare_account_id: Some("acct-secret-id".to_string()),
                cloudflare_api_token: Some(secret.to_string()),
                cloudflare_free_plan_confirmed: Some(true),
                ..Default::default()
            },
        )
        .unwrap();
        let prefs = load_prefs(tmp.path());

        let catalog_json = serde_json::to_string(&providers_response(tmp.path(), &prefs)).unwrap();
        assert!(!catalog_json.contains(secret));
        assert!(!catalog_json.contains("acct-secret-id"));

        let req = sample_req(ModelCategory::Image, "test redaction");
        let reg = MediaJobRegistry::new();
        let (st, body) = execute_cloud_media_with(
            tmp.path(),
            &approvals,
            &prefs,
            &req,
            PrivacyLevel::Public,
            ws,
            Arc::clone(&reg),
            true,
            CloudMediaTestOptions {
                cloudflare_base: Some(format!("http://{addr}/echo-secret-error")),
                allow_loopback_for_test: true,
                allow_ambient_sources: false,
                ..Default::default()
            },
        )
        .await;
        assert_eq!(st, StatusCode::BAD_GATEWAY);
        let body_str = serde_json::to_string(&body).unwrap();
        let status_str = serde_json::to_string(&reg.status()).unwrap();
        assert!(!body_str.contains(secret), "secret leaked in body: {body_str}");
        assert!(
            !status_str.contains(secret),
            "secret leaked in MediaJobStatus: {status_str}"
        );
        assert!(body_str.contains("[REDACTED]"));

        server.abort();
    }

    #[tokio::test]
    async fn free_ai_stack_dotenv_keys_reused_only_from_home_and_cloudflare_fal_never_use_ambient() {
        let tmp = tempfile::tempdir().unwrap();
        let stack_dir = tmp.path().join("free-ai-stack");
        std::fs::create_dir_all(&stack_dir).unwrap();
        std::fs::write(
            stack_dir.join(".env"),
            "OPENROUTER_API_KEY=sk-or-stack-key\nGEMINI_API_KEY=AIzaStackGeminiKey\nCLOUDFLARE_API_TOKEN=cf-should-be-ignored\nCLOUDFLARE_ACCOUNT_ID=acct-should-be-ignored\nFAL_KEY=fal-should-be-ignored\n",
        )
        .unwrap();

        let prefs = LocalModelsPrefs::default();
        let providers = cloud_media_providers_with(tmp.path(), &prefs, false);
        let or_p = providers.iter().find(|p| p.id == "openrouter").unwrap();
        let gem_p = providers.iter().find(|p| p.id == "gemini").unwrap();
        let cf_p = providers
            .iter()
            .find(|p| p.id == "cloudflare_workers_ai")
            .unwrap();
        let fal_p = providers.iter().find(|p| p.id == "fal").unwrap();

        assert!(or_p.configured);
        assert_eq!(or_p.key_source.as_deref(), Some("free_ai_stack_env"));
        assert!(gem_p.configured);
        assert_eq!(gem_p.key_source.as_deref(), Some("free_ai_stack_env"));
        assert!(
            !cf_p.configured,
            "Cloudflare must NEVER read ambient/.env credentials"
        );
        assert!(
            !fal_p.configured,
            "fal.ai must NEVER read ambient/.env credentials"
        );

        let serialized = serde_json::to_string(&providers).unwrap();
        assert!(!serialized.contains("sk-or-stack-key"));
        assert!(!serialized.contains("AIzaStackGeminiKey"));
    }

    #[tokio::test]
    async fn gemini_interactions_strict_headers_schema_pricing_and_response_variants() {
        let png_b64 = base64::engine::general_purpose::STANDARD.encode(VALID_PNG);
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_c = Arc::clone(&calls);
        let png_b64_c = png_b64.clone();

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new().route(
            "/v1beta/interactions",
            post(move |headers: HeaderMap, Json(body): Json<Value>| {
                let c = Arc::clone(&calls_c);
                let b64 = png_b64_c.clone();
                async move {
                    if let Err(err) = reject_extra_keys(&body, &["model", "input"]) {
                        return err;
                    }
                    if headers.get("x-goog-api-key").and_then(|v| v.to_str().ok())
                        != Some("AIzaStrictGeminiKey12345")
                    {
                        return (
                            StatusCode::UNAUTHORIZED,
                            Json(json!({ "error": "missing or invalid x-goog-api-key" })),
                        );
                    }
                    if headers.get("api-revision").and_then(|v| v.to_str().ok())
                        != Some(GEMINI_API_REVISION)
                    {
                        return (
                            StatusCode::BAD_REQUEST,
                            Json(json!({ "error": "missing or invalid Api-Revision" })),
                        );
                    }
                    if body["model"] != GEMINI_DEFAULT_MODEL
                        || body["input"][0]["type"] != "text"
                        || body["input"][0]["text"].as_str().is_none()
                    {
                        return (
                            StatusCode::BAD_REQUEST,
                            Json(json!({ "error": format!("invalid gemini payload: {body}") })),
                        );
                    }
                    let n = c.fetch_add(1, Ordering::SeqCst);
                    if n == 0 {
                        (
                            StatusCode::OK,
                            Json(json!({
                                "output_image": { "data": b64, "mime_type": "image/png" }
                            })),
                        )
                    } else {
                        (
                            StatusCode::OK,
                            Json(json!({
                                "outputs": [
                                    { "type": "text", "text": "here is your image" },
                                    { "type": "image", "data": b64, "mime_type": "image/png" }
                                ]
                            })),
                        )
                    }
                }
            }),
        );
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let approvals = ApprovalGate::new(tmp.path().to_path_buf());
        save_cloud_media_secret(tmp.path(), "GEMINI_API_KEY", Some("AIzaStrictGeminiKey12345"))
            .unwrap();
        let prefs = load_prefs(tmp.path());
        let opts = CloudMediaTestOptions {
            gemini_base: Some(format!("http://{addr}")),
            allow_loopback_for_test: true,
            allow_ambient_sources: false,
            ..Default::default()
        };

        // Variant 1: output_image.data
        let mut req1 = sample_req(ModelCategory::Image, "a glass teacup");
        req1.cloud_provider = Some("gemini".to_string());
        let (st1, body1) = execute_cloud_media_with(
            tmp.path(),
            &approvals,
            &prefs,
            &req1,
            PrivacyLevel::Public,
            ws.clone(),
            MediaJobRegistry::new(),
            true,
            opts.clone(),
        )
        .await;
        assert_eq!(st1, StatusCode::ACCEPTED);
        assert_eq!(body1["model"], GEMINI_DEFAULT_MODEL);
        assert_eq!(body1["estimated_cost_usd"], 0.08);
        let appr1 = body1["approval_id"].as_str().unwrap().to_string();
        approvals.decide(&appr1, ApprovalDecision::Allow).unwrap();
        let (st1_ok, body1_ok) = execute_cloud_media_with(
            tmp.path(),
            &approvals,
            &prefs,
            &req1,
            PrivacyLevel::Public,
            ws.clone(),
            MediaJobRegistry::new(),
            true,
            opts.clone(),
        )
        .await;
        assert_eq!(st1_ok, StatusCode::OK, "body1_ok={body1_ok}");
        assert_eq!(body1_ok["ok"], true);
        let rel1 = body1_ok["workspace_path"].as_str().unwrap();
        assert_eq!(std::fs::read(ws.join(rel1)).unwrap(), VALID_PNG);

        // Variant 2: outputs[*] image block
        let mut req2 = sample_req(ModelCategory::Image, "a lantern at dusk");
        req2.cloud_provider = Some("gemini".to_string());
        let (st2, body2) = execute_cloud_media_with(
            tmp.path(),
            &approvals,
            &prefs,
            &req2,
            PrivacyLevel::Public,
            ws.clone(),
            MediaJobRegistry::new(),
            true,
            opts.clone(),
        )
        .await;
        assert_eq!(st2, StatusCode::ACCEPTED);
        let appr2 = body2["approval_id"].as_str().unwrap().to_string();
        approvals.decide(&appr2, ApprovalDecision::Allow).unwrap();
        let (st2_ok, body2_ok) = execute_cloud_media_with(
            tmp.path(),
            &approvals,
            &prefs,
            &req2,
            PrivacyLevel::Public,
            ws.clone(),
            MediaJobRegistry::new(),
            true,
            opts,
        )
        .await;
        assert_eq!(st2_ok, StatusCode::OK, "body2_ok={body2_ok}");
        assert_eq!(body2_ok["ok"], true);
        let rel2 = body2_ok["workspace_path"].as_str().unwrap();
        assert_eq!(std::fs::read(ws.join(rel2)).unwrap(), VALID_PNG);
        assert_eq!(calls.load(Ordering::SeqCst), 2);

        server.abort();
    }

    #[tokio::test]
    async fn approving_paid_cloud_media_via_decide_auto_runs_once_and_attaches_to_agent_history() {
        let png_b64 = base64::engine::general_purpose::STANDARD.encode(VALID_PNG);
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_c = Arc::clone(&hits);

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new().route(
            "/v1/images/generations",
            post(move |Json(body): Json<Value>| {
                let b64 = png_b64.clone();
                let h = Arc::clone(&hits_c);
                async move {
                    if let Err(err) = reject_extra_keys(
                        &body,
                        &["model", "prompt", "aspect_ratio", "resolution", "response_format"],
                    ) {
                        return err;
                    }
                    h.fetch_add(1, Ordering::SeqCst);
                    (
                        StatusCode::OK,
                        Json(json!({ "data": [{ "b64_json": b64 }] })),
                    )
                }
            }),
        );
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let tmp = tempfile::tempdir().unwrap();
        let state = crate::companion::team::tests::state(tmp.path()).await;
        let home = state.kernel.config().home.clone();
        let session_id = state.kernel.default_session().to_string();
        let ws = state
            .kernel
            .session(&session_id)
            .unwrap()
            .vfs
            .workspace()
            .to_path_buf();

        // Create a real agent record in agents.json so we can verify history attachment.
        let agent_id = crate::bots::create_test_agent_for_media(&home);

        save_cloud_media_secret(&home, "XAI_API_KEY", Some("xai-auto-resume-secret")).unwrap();
        let prefs = load_prefs(&home);

        let mut req = sample_req(ModelCategory::Image, "a golden retriever in a sunny park");
        req.cloud_provider = Some("xai".to_string());
        req.agent_id = Some(agent_id.clone());
        req.session = Some(session_id.clone());

        let opts = CloudMediaTestOptions {
            xai_base: Some(format!("http://{addr}")),
            allow_loopback_for_test: true,
            allow_ambient_sources: false,
            ..Default::default()
        };

        // 1. First call queues ApprovalGate and stores PendingPaidMediaJob.
        let (st1, body1) = execute_cloud_media_with(
            &home,
            &state.kernel.approvals(),
            &prefs,
            &req,
            PrivacyLevel::Public,
            ws.clone(),
            MediaJobRegistry::new(),
            false,
            opts,
        )
        .await;
        assert_eq!(st1, StatusCode::ACCEPTED, "body1={body1}");
        assert_eq!(body1["needs_paid_approval"], true);
        let approval_id = body1["approval_id"].as_str().unwrap().to_string();
        assert_eq!(hits.load(Ordering::SeqCst), 0);

        // 2. Approve via dashboard::approvals_decide (POST /api/approvals/{id}/decide handler).
        let decide_res = crate::dashboard::approvals_decide(
            axum::extract::State(state.clone()),
            axum::extract::Path(approval_id.clone()),
            axum::Json(crate::dashboard::ApprovalDecideBody {
                decision: "allow".to_string(),
            }),
        )
        .await;
        assert_eq!(decide_res.status(), StatusCode::OK);

        // Wait for background auto-run task to finish and attach to agent history.
        let mut attached_path: Option<String> = None;
        for _ in 0..80 {
            let msgs = crate::bots::agent_messages_for_test(&home, &agent_id);
            if let Some(m) = msgs.iter().find(|m| m.get("media_job_id").is_some()) {
                attached_path = m["files"][0].as_str().map(ToString::to_string);
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let rel = attached_path.expect("approved paid media job must auto-run and attach output file to agent history");
        assert!(rel.starts_with("media/cloud_xai_"));
        assert!(rel.ends_with(".png"));
        assert_eq!(std::fs::read(ws.join(&rel)).unwrap(), VALID_PNG);
        assert_eq!(hits.load(Ordering::SeqCst), 1, "must execute exactly once");

        // 3. Attempting to resume again MUST fail and NEVER execute a second time!
        let second_resume = resume_approved_paid_media_job(&state, &approval_id).await;
        assert!(second_resume.is_err());
        assert_eq!(hits.load(Ordering::SeqCst), 1, "must NEVER execute twice");

        server.abort();
    }
}
