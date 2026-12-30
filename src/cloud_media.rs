//! Cloud image and video generation providers with privacy, approval, SSRF, and redaction invariants.
//!
//! Security & privacy invariants:
//! - Private jobs (`PrivacyLevel::Private` / `private: true`) are hard-blocked and NEVER leave this PC.
//! - Free cloud tier (Cloudflare Workers AI Flux-1-Schnell) is preferred before any paid provider.
//! - Every paid provider (and any provider with unknown pricing) requires a single-use,
//!   request-bound approval token (`CLOUD_MEDIA_APPROVALS`, 10-min TTL) before executing.
//! - Outbound URLs and remote media downloads enforce HTTPS (except explicit test-only loopback),
//!   DNS IP filtering against loopback/private/link-local/CGNAT/multicast/unspecified ranges,
//!   no automatic redirects, streaming byte caps (50 MB image / 200 MB video), and magic-byte validation.
//! - API keys are never logged, never returned in API responses, and redacted from all error strings.

use crate::local_models::{
    load_prefs, save_prefs, LocalModelsPrefs, MediaGenerateRequest, MediaJobRegistry,
    ModelCategory, PrivacyLevel,
};
use axum::http::StatusCode;
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

pub const FREE_VIDEO_NOTE: &str = "No major cloud provider currently offers a reliable no-card free video generation API (late 2026); cloud video requires paid-cloud approval or a local ComfyUI video model.";
pub const MODAL_GPU_NOTE: &str = "OSminiAI also supports optional on-demand paid Modal GPU jobs (see src/modal_jobs.rs) behind explicit approval.";

const CLOUDFLARE_DEFAULT_BASE: &str = "https://api.cloudflare.com";
const CLOUDFLARE_DEFAULT_MODEL: &str = "@cf/black-forest-labs/flux-1-schnell";

const XAI_DEFAULT_BASE: &str = "https://api.x.ai";
const XAI_DEFAULT_IMAGE_MODEL: &str = "grok-imagine-image-2.0";
const XAI_DEFAULT_VIDEO_MODEL: &str = "grok-imagine-video-1.5-lite";
const XAI_IMAGE_COST_USD: f64 = 0.04;
const XAI_VIDEO_5S_COST_USD: f64 = 0.10; // $0.02/sec at 480p * 5s

const OPENROUTER_DEFAULT_BASE: &str = "https://openrouter.ai";
const OPENROUTER_DEFAULT_MODEL: &str = "google/gemini-2.5-flash-image";
const OPENROUTER_IMAGE_COST_USD: f64 = 0.04;

const GEMINI_DEFAULT_BASE: &str = "https://generativelanguage.googleapis.com";
const GEMINI_DEFAULT_MODEL: &str = "gemini-nano-banana-2.1";
const GEMINI_IMAGE_COST_USD: f64 = 0.04;

pub const MAX_IMAGE_BYTES: usize = 50 * 1024 * 1024; // 50 MB
pub const MAX_VIDEO_BYTES: usize = 200 * 1024 * 1024; // 200 MB
pub const IMAGE_TIMEOUT: Duration = Duration::from_secs(120);
pub const VIDEO_TIMEOUT: Duration = Duration::from_secs(300);
const APPROVAL_TTL: Duration = Duration::from_secs(10 * 60);

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CloudMediaConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cloudflare_account_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cloudflare_api_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub xai_api_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub openrouter_api_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub openrouter_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gemini_api_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gemini_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub openai_compatible_base_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub openai_compatible_api_key: Option<String>,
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
            && self.cloudflare_api_token.is_none()
            && self.xai_api_key.is_none()
            && self.openrouter_api_key.is_none()
            && self.openrouter_model.is_none()
            && self.gemini_api_key.is_none()
            && self.gemini_model.is_none()
            && self.openai_compatible_base_url.is_none()
            && self.openai_compatible_api_key.is_none()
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
    pub xai_api_key: Option<String>,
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
    pub openrouter_base: Option<String>,
    pub gemini_base: Option<String>,
    pub allow_loopback_for_test: bool,
    pub video_poll_interval: Option<Duration>,
    pub ignore_process_env: bool,
}

// ---------------------------------------------------------------------------
// Secret lookup & redaction (NEVER log or return plaintext keys)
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

fn lookup_free_ai_stack_env(home: &Path, key: &str) -> Option<String> {
    let dirs: Vec<PathBuf> = crate::bots::stack::directories(home).collect();
    // Prefer validated stack dir first, then any candidate dir containing `.env`.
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

fn lookup_secret(
    pref_val: Option<&str>,
    home: &Path,
    env_key: &str,
    ignore_process_env: bool,
) -> Option<ResolvedSecret> {
    if let Some(v) = clean_opt(pref_val) {
        return Some(ResolvedSecret {
            value: v,
            source: "prefs",
        });
    }
    if let Some(v) = lookup_free_ai_stack_env(home, env_key) {
        return Some(ResolvedSecret {
            value: v,
            source: "free_ai_stack_env",
        });
    }
    if !ignore_process_env {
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
    // Scrub Bearer tokens if any upstream error echoed headers.
    let lower = out.to_ascii_lowercase();
    if let Some(pos) = lower.find("bearer ") {
        let start = pos + "bearer ".len();
        let end = out[start..]
            .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ',' | '}'))
            .map(|i| start + i)
            .unwrap_or(out.len());
        if end > start {
            out.replace_range(start..end, "[REDACTED]");
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Providers catalog
// ---------------------------------------------------------------------------

pub fn cloud_media_providers(home: &Path, prefs: &LocalModelsPrefs) -> Vec<CloudMediaProviderInfo> {
    cloud_media_providers_with(home, prefs, false)
}

pub(crate) fn cloud_media_providers_with(
    home: &Path,
    prefs: &LocalModelsPrefs,
    ignore_process_env: bool,
) -> Vec<CloudMediaProviderInfo> {
    let cfg = &prefs.cloud_media;

    let cf_account = lookup_secret(
        cfg.cloudflare_account_id.as_deref(),
        home,
        "CLOUDFLARE_ACCOUNT_ID",
        ignore_process_env,
    );
    let cf_token = lookup_secret(
        cfg.cloudflare_api_token.as_deref(),
        home,
        "CLOUDFLARE_API_TOKEN",
        ignore_process_env,
    );
    let cf_configured = cf_account.is_some() && cf_token.is_some();
    let cf_source = cf_token.as_ref().map(|s| s.source.to_string());

    let xai_key = lookup_secret(
        cfg.xai_api_key.as_deref(),
        home,
        "XAI_API_KEY",
        ignore_process_env,
    );
    let or_key = lookup_secret(
        cfg.openrouter_api_key.as_deref(),
        home,
        "OPENROUTER_API_KEY",
        ignore_process_env,
    );
    let gemini_key = lookup_secret(
        cfg.gemini_api_key.as_deref(),
        home,
        "GEMINI_API_KEY",
        ignore_process_env,
    );

    let oai_base = clean_opt(cfg.openai_compatible_base_url.as_deref());
    let oai_key = clean_opt(cfg.openai_compatible_api_key.as_deref());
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
            free_tier: true,
            configured: cf_configured,
            key_source: if cf_configured { cf_source } else { None },
            default_image_model: Some(CLOUDFLARE_DEFAULT_MODEL.to_string()),
            default_video_model: None,
            estimated_image_cost_usd: Some(0.0),
            estimated_video_cost_usd: None,
            pricing_note: "Free tier: 10,000 Neurons/day on Workers Free (no billing card required, hard-stops at limit, zero data retention). Needs CLOUDFLARE_ACCOUNT_ID and CLOUDFLARE_API_TOKEN.".to_string(),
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
            estimated_video_cost_usd: Some(XAI_VIDEO_5S_COST_USD),
            pricing_note: "Paid behind per-job approval: ~$0.04/image (grok-imagine-image-2.0) and ~$0.02/sec at 480p (~$0.10 for 5s, grok-imagine-video-1.5-lite).".to_string(),
            docs_urls: vec![
                "https://docs.x.ai/developers/model-capabilities/video".to_string(),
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
            pricing_note: "Paid behind per-job approval (~$0.04/image). Automatically reuses OPENROUTER_API_KEY from Free AI Stack .env if present.".to_string(),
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
            pricing_note: "Paid behind per-job approval (~$0.04/image; treated as paid because free-tier image quotas vary). Automatically reuses GEMINI_API_KEY from Free AI Stack .env if present.".to_string(),
            docs_urls: vec![
                "https://ai.google.dev/gemini-api/docs/image-generation".to_string(),
            ],
        },
        CloudMediaProviderInfo {
            id: "openai_compatible".to_string(),
            name: "OpenAI-Compatible Image API".to_string(),
            categories: vec!["image".to_string()],
            free_tier: false,
            configured: oai_configured,
            key_source: if oai_configured {
                Some("prefs".to_string())
            } else {
                None
            },
            default_image_model: oai_model,
            default_video_model: None,
            estimated_image_cost_usd: None,
            estimated_video_cost_usd: None,
            pricing_note: "Paid / unknown cost behind per-job approval. Requires custom base_url (https://), api_key, and model.".to_string(),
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
    ignore_process_env: bool,
) -> CloudAvailability {
    let cat_str = category.as_str();
    let mut avail = CloudAvailability::default();
    for p in cloud_media_providers_with(home, prefs, ignore_process_env) {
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

    let c = &mut prefs.cloud_media;
    apply_field(&mut c.cloudflare_account_id, update.cloudflare_account_id);
    apply_field(&mut c.cloudflare_api_token, update.cloudflare_api_token);
    apply_field(&mut c.xai_api_key, update.xai_api_key);
    apply_field(&mut c.openrouter_api_key, update.openrouter_api_key);
    apply_field(&mut c.openrouter_model, update.openrouter_model);
    apply_field(&mut c.gemini_api_key, update.gemini_api_key);
    apply_field(&mut c.gemini_model, update.gemini_model);
    apply_field(
        &mut c.openai_compatible_base_url,
        update.openai_compatible_base_url,
    );
    apply_field(
        &mut c.openai_compatible_api_key,
        update.openai_compatible_api_key,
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
// Single-use per-job paid approval gate (CLOUD_MEDIA_APPROVALS)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct PaidApprovalEntry {
    provider: String,
    model: String,
    category: ModelCategory,
    prompt_hash: String,
    estimated_cost_usd_bits: Option<u64>,
    created_at: Instant,
}

static CLOUD_MEDIA_APPROVALS: OnceLock<Mutex<HashMap<String, PaidApprovalEntry>>> = OnceLock::new();

fn approvals_map() -> &'static Mutex<HashMap<String, PaidApprovalEntry>> {
    CLOUD_MEDIA_APPROVALS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn hash_prompt(prompt: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(prompt.as_bytes());
    hex::encode(hasher.finalize())
}

fn issue_approval_token(
    provider: &str,
    model: &str,
    category: ModelCategory,
    prompt: &str,
    estimated_cost_usd: Option<f64>,
) -> String {
    let token = format!(
        "cma_{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    );
    let entry = PaidApprovalEntry {
        provider: provider.to_string(),
        model: model.to_string(),
        category,
        prompt_hash: hash_prompt(prompt),
        estimated_cost_usd_bits: estimated_cost_usd.map(f64::to_bits),
        created_at: Instant::now(),
    };
    if let Ok(mut map) = approvals_map().lock() {
        map.retain(|_, v| v.created_at.elapsed() < APPROVAL_TTL);
        map.insert(token.clone(), entry);
    }
    token
}

fn try_consume_approval_token(
    token: &str,
    provider: &str,
    model: &str,
    category: ModelCategory,
    prompt: &str,
    estimated_cost_usd: Option<f64>,
) -> bool {
    let trimmed = token.trim();
    if trimmed.is_empty() {
        return false;
    }
    let prompt_hash = hash_prompt(prompt);
    let cost_bits = estimated_cost_usd.map(f64::to_bits);
    let Ok(mut map) = approvals_map().lock() else {
        return false;
    };
    map.retain(|_, v| v.created_at.elapsed() < APPROVAL_TTL);
    let matches = map.get(trimmed).is_some_and(|entry| {
        entry.provider == provider
            && entry.model == model
            && entry.category == category
            && entry.prompt_hash == prompt_hash
            && entry.estimated_cost_usd_bits == cost_bits
    });
    if matches {
        map.remove(trimmed);
        true
    } else {
        false
    }
}

// ---------------------------------------------------------------------------
// SSRF protection, magic bytes, and bounded media download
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
    ip.is_loopback() // ::1
        || ip.is_unspecified() // ::
        || ip.is_multicast() // ff00::/8
        || (segs[0] & 0xfe00) == 0xfc00 // fc00::/7 unique local
        || (segs[0] & 0xffc0) == 0xfe80 // fe80::/10 link-local
}

pub async fn validate_outbound_url_ssrf(
    url_str: &str,
    allow_loopback_for_test: bool,
) -> Result<(reqwest::Url, String, Vec<SocketAddr>), String> {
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

    let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host_unbracketed.as_str(), port))
        .await
        .map_err(|e| format!("Could not resolve host '{host_unbracketed}': {e}"))?
        .collect();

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

    Ok((url, host_unbracketed, addrs))
}

fn build_pinned_client(
    host: &str,
    addrs: &[SocketAddr],
    timeout: Duration,
    allow_loopback_for_test: bool,
) -> Result<reqwest::Client, String> {
    let mut builder = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(15))
        .timeout(timeout)
        .resolve_to_addrs(host, addrs);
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

/// Download remote media bytes with SSRF protection, no redirects, streaming size limit,
/// cancellation support, timeout, and magic-byte validation.
pub async fn download_media_url_checked(
    url_str: &str,
    category: ModelCategory,
    max_bytes: usize,
    timeout: Duration,
    mut cancel_rx: Option<&mut tokio::sync::watch::Receiver<bool>>,
    allow_loopback_for_test: bool,
) -> Result<(Vec<u8>, &'static str), String> {
    let (url, host, addrs) = validate_outbound_url_ssrf(url_str, allow_loopback_for_test).await?;
    let client = build_pinned_client(&host, &addrs, timeout, allow_loopback_for_test)?;

    let deadline = tokio::time::Instant::now() + timeout;

    let send_fut = client.get(url).send();
    let mut resp = if let Some(rx) = cancel_rx.as_deref_mut() {
        tokio::select! {
            _ = rx.changed() => {
                if *rx.borrow() {
                    return Err("Media generation was cancelled.".to_string());
                }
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

fn decode_base64_or_data_url(raw: &str, category: ModelCategory) -> Result<(Vec<u8>, &'static str), String> {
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
    // Quick upper-bound check before allocating decoded buffer.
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
    },
    Xai {
        base_url: String,
        api_key: String,
        model: String,
        category: ModelCategory,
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
            SelectedProvider::OpenRouter { .. } => "openrouter",
            SelectedProvider::Gemini { .. } => "gemini",
            SelectedProvider::OpenAiCompatible { .. } => "openai_compatible",
        }
    }

    fn model(&self) -> &str {
        match self {
            SelectedProvider::CloudflareWorkersAi { model, .. }
            | SelectedProvider::Xai { model, .. }
            | SelectedProvider::OpenRouter { model, .. }
            | SelectedProvider::Gemini { model, .. }
            | SelectedProvider::OpenAiCompatible { model, .. } => model,
        }
    }

    fn is_free(&self) -> bool {
        matches!(self, SelectedProvider::CloudflareWorkersAi { .. })
    }

    fn estimated_cost_usd(&self) -> Option<f64> {
        match self {
            SelectedProvider::CloudflareWorkersAi { .. } => Some(0.0),
            SelectedProvider::Xai { category, .. } => match category {
                ModelCategory::Video => Some(XAI_VIDEO_5S_COST_USD),
                _ => Some(XAI_IMAGE_COST_USD),
            },
            SelectedProvider::OpenRouter { .. } => Some(OPENROUTER_IMAGE_COST_USD),
            SelectedProvider::Gemini { .. } => Some(GEMINI_IMAGE_COST_USD),
            SelectedProvider::OpenAiCompatible { .. } => None,
        }
    }

    fn pricing_note(&self) -> String {
        match self {
            SelectedProvider::CloudflareWorkersAi { .. } => {
                "Free tier (10,000 Neurons/day on Workers Free, no card required).".to_string()
            }
            SelectedProvider::Xai { category, .. } => match category {
                ModelCategory::Video => {
                    "Paid cloud video (~$0.02/sec at 480p, estimated $0.10 for 5s).".to_string()
                }
                _ => "Paid cloud image (estimated $0.04/image).".to_string(),
            },
            SelectedProvider::OpenRouter { .. } => {
                "Paid cloud image via OpenRouter (estimated $0.04/image).".to_string()
            }
            SelectedProvider::Gemini { .. } => {
                "Paid cloud image via Google Gemini (estimated $0.04/image; treated as paid behind approval).".to_string()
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
            let account = lookup_secret(
                cfg.cloudflare_account_id.as_deref(),
                home,
                "CLOUDFLARE_ACCOUNT_ID",
                opts.ignore_process_env,
            )
            .ok_or_else(|| "Cloudflare Workers AI requires CLOUDFLARE_ACCOUNT_ID.".to_string())?;
            let token = lookup_secret(
                cfg.cloudflare_api_token.as_deref(),
                home,
                "CLOUDFLARE_API_TOKEN",
                opts.ignore_process_env,
            )
            .ok_or_else(|| "Cloudflare Workers AI requires CLOUDFLARE_API_TOKEN.".to_string())?;
            Ok(SelectedProvider::CloudflareWorkersAi {
                base_url: opts
                    .cloudflare_base
                    .clone()
                    .unwrap_or_else(|| CLOUDFLARE_DEFAULT_BASE.to_string()),
                account_id: account.value,
                api_token: token.value,
                model: CLOUDFLARE_DEFAULT_MODEL.to_string(),
            })
        }
        "xai" => {
            let api_key = lookup_secret(
                cfg.xai_api_key.as_deref(),
                home,
                "XAI_API_KEY",
                opts.ignore_process_env,
            )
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
        "openrouter" => {
            if category != ModelCategory::Image {
                return Err("OpenRouter cloud media only supports image generation.".to_string());
            }
            let api_key = lookup_secret(
                cfg.openrouter_api_key.as_deref(),
                home,
                "OPENROUTER_API_KEY",
                opts.ignore_process_env,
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
            let api_key = lookup_secret(
                cfg.gemini_api_key.as_deref(),
                home,
                "GEMINI_API_KEY",
                opts.ignore_process_env,
            )
            .ok_or_else(|| "Google Gemini image generation requires GEMINI_API_KEY.".to_string())?;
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
            let api_key = clean_opt(cfg.openai_compatible_api_key.as_deref()).ok_or_else(|| {
                "OpenAI-compatible provider requires openai_compatible_api_key.".to_string()
            })?;
            let model = clean_opt(cfg.openai_compatible_model.as_deref()).ok_or_else(|| {
                "OpenAI-compatible provider requires openai_compatible_model.".to_string()
            })?;
            Ok(SelectedProvider::OpenAiCompatible {
                base_url: base_url.trim_end_matches('/').to_string(),
                api_key,
                model,
            })
        }
        other => Err(format!(
            "Unknown cloud media provider '{other}'. Valid providers: cloudflare_workers_ai, xai, openrouter, gemini, openai_compatible."
        )),
    }
}

fn select_provider(
    explicit: Option<&str>,
    category: ModelCategory,
    home: &Path,
    prefs: &LocalModelsPrefs,
    opts: &CloudMediaTestOptions,
) -> Result<SelectedProvider, String> {
    if let Some(id) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        return try_build_provider(&id.to_ascii_lowercase(), category, home, prefs, opts);
    }

    // Order: always prefer free tier first (`cloudflare_workers_ai` for images),
    // then user's preferred provider (if set), then remaining paid providers.
    let mut order: Vec<String> = Vec::new();
    match category {
        ModelCategory::Image => {
            order.push("cloudflare_workers_ai".to_string());
            if let Some(pref) = clean_opt(prefs.cloud_media.preferred_image_provider.as_deref()) {
                let p = pref.to_ascii_lowercase();
                if !order.contains(&p) {
                    order.push(p);
                }
            }
            for fallback in ["xai", "openrouter", "gemini", "openai_compatible"] {
                if !order.iter().any(|x| x == fallback) {
                    order.push(fallback.to_string());
                }
            }
        }
        ModelCategory::Video => {
            if let Some(pref) = clean_opt(prefs.cloud_media.preferred_video_provider.as_deref()) {
                order.push(pref.to_ascii_lowercase());
            }
            if !order.iter().any(|x| x == "xai") {
                order.push("xai".to_string());
            }
        }
        ModelCategory::Coding => {
            return Err("Cloud media only supports image or video categories.".to_string());
        }
    }

    for id in order {
        if let Ok(selected) = try_build_provider(&id, category, home, prefs, opts) {
            return Ok(selected);
        }
    }

    if category == ModelCategory::Video {
        Err(format!(
            "No cloud video provider is configured. {FREE_VIDEO_NOTE}"
        ))
    } else {
        Err("No cloud image provider is configured yet. Add Cloudflare Workers AI (free tier), xAI, OpenRouter, Gemini, or an OpenAI-compatible image provider.".to_string())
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
    let (url, host, addrs) = validate_outbound_url_ssrf(url_str, allow_loopback_for_test).await?;
    let client = build_pinned_client(&host, &addrs, timeout, allow_loopback_for_test)?;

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
    let (url, host, addrs) = validate_outbound_url_ssrf(url_str, allow_loopback_for_test).await?;
    let client = build_pinned_client(&host, &addrs, timeout, allow_loopback_for_test)?;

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

fn extract_openrouter_image_source(val: &Value) -> Option<String> {
    let msg = &val["choices"][0]["message"];
    if let Some(images) = msg["images"].as_array() {
        for item in images {
            if let Some(url) = item["image_url"]["url"]
                .as_str()
                .or_else(|| item["url"].as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return Some(url.to_string());
            }
        }
    }
    if let Some(parts) = msg["content"].as_array() {
        for part in parts {
            if let Some(url) = part["image_url"]["url"]
                .as_str()
                .or_else(|| part["url"].as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return Some(url.to_string());
            }
            if let Some(data) = part["inline_data"]["data"]
                .as_str()
                .or_else(|| part["inlineData"]["data"].as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return Some(data.to_string());
            }
        }
    }
    if let Some(content) = msg["content"].as_str() {
        if let Some(idx) = content.find("data:image/") {
            let rest = &content[idx..];
            let end = rest
                .find(|c: char| c.is_whitespace() || matches!(c, ')' | '"' | '\'' | '>'))
                .unwrap_or(rest.len());
            let candidate = rest[..end].trim();
            if !candidate.is_empty() {
                return Some(candidate.to_string());
            }
        }
    }
    None
}

async fn invoke_provider(
    provider: &SelectedProvider,
    prompt: &str,
    steps: Option<u32>,
    registry: &MediaJobRegistry,
    job_id: &str,
    cancel_rx: &mut tokio::sync::watch::Receiver<bool>,
    opts: &CloudMediaTestOptions,
) -> Result<(Vec<u8>, &'static str), String> {
    let allow_loopback = opts.allow_loopback_for_test;
    match provider {
        SelectedProvider::CloudflareWorkersAi {
            base_url,
            account_id,
            api_token,
            model,
        } => {
            registry.set_state(job_id, "running", "Generating image on Cloudflare Workers AI");
            let url = format!(
                "{}/client/v4/accounts/{}/ai/run/{}",
                base_url.trim_end_matches('/'),
                account_id,
                model
            );
            let num_steps = steps.unwrap_or(4).clamp(1, 8);
            let body = json!({
                "prompt": prompt,
                "num_steps": num_steps,
            });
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
            let b64 = val["result"]["image"]
                .as_str()
                .ok_or_else(|| "Cloudflare Workers AI response did not contain result.image.".to_string())?;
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
                "duration": 5,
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
                if let Some(url) = p_val["video"]["url"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    break url.to_string();
                }
                let st = p_val["status"]
                    .as_str()
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if matches!(st.as_str(), "failed" | "error" | "expired" | "cancelled") {
                    let detail = p_val["error"]
                        .as_str()
                        .or_else(|| p_val["error"]["message"].as_str())
                        .unwrap_or("xAI video generation failed.");
                    return Err(detail.to_string());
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
        SelectedProvider::OpenRouter {
            base_url,
            api_key,
            model,
        } => {
            registry.set_state(job_id, "running", "Generating image on OpenRouter");
            let url = format!("{}/api/v1/chat/completions", base_url.trim_end_matches('/'));
            let body = json!({
                "model": model,
                "modalities": ["image", "text"],
                "messages": [{"role": "user", "content": prompt}],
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
            let src = extract_openrouter_image_source(&val).ok_or_else(|| {
                "OpenRouter response did not include an image in choices[0].message.".to_string()
            })?;
            if src.starts_with("http://") || src.starts_with("https://") {
                download_media_url_checked(
                    &src,
                    ModelCategory::Image,
                    MAX_IMAGE_BYTES,
                    IMAGE_TIMEOUT,
                    Some(cancel_rx),
                    allow_loopback,
                )
                .await
            } else {
                decode_base64_or_data_url(&src, ModelCategory::Image)
            }
        }
        SelectedProvider::Gemini {
            base_url,
            api_key,
            model,
        } => {
            registry.set_state(job_id, "running", "Generating image on Google Gemini");
            let url = format!(
                "{}/v1beta/models/{}:generateContent",
                base_url.trim_end_matches('/'),
                model
            );
            let body = json!({
                "contents": [{"parts": [{"text": prompt}]}],
                "generationConfig": {"responseModalities": ["IMAGE"]},
            });
            let headers = vec![("x-goog-api-key", api_key.clone())];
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
            let parts = val["candidates"][0]["content"]["parts"]
                .as_array()
                .ok_or_else(|| "Gemini response did not include candidates[0].content.parts.".to_string())?;
            let b64 = parts
                .iter()
                .find_map(|p| {
                    p["inlineData"]["data"]
                        .as_str()
                        .or_else(|| p["inline_data"]["data"].as_str())
                })
                .ok_or_else(|| {
                    "Gemini response did not contain inlineData.data image bytes.".to_string()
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

async fn run_cloud_job_inner(
    provider: SelectedProvider,
    prompt: String,
    steps: Option<u32>,
    workspace: PathBuf,
    registry: Arc<MediaJobRegistry>,
    job_id: String,
    mut cancel_rx: tokio::sync::watch::Receiver<bool>,
    opts: CloudMediaTestOptions,
) {
    let secrets: Vec<String> = provider
        .secrets()
        .into_iter()
        .map(ToString::to_string)
        .collect();
    let secret_refs: Vec<&str> = secrets.iter().map(String::as_str).collect();

    let result = invoke_provider(
        &provider,
        &prompt,
        steps,
        &registry,
        &job_id,
        &mut cancel_rx,
        &opts,
    )
    .await;

    if *cancel_rx.borrow() {
        registry.clear_active(&job_id);
        return;
    }

    match result {
        Ok((bytes, ext)) => {
            let media_dir = workspace.join("media");
            if let Err(e) = tokio::fs::create_dir_all(&media_dir).await {
                let err = redact_secrets(
                    &format!("Could not create workspace media folder: {e}"),
                    &secret_refs,
                );
                registry.finish_failed(&job_id, err);
                return;
            }
            let short_id = job_id
                .strip_prefix("media-")
                .unwrap_or(&job_id);
            let filename = format!("cloud_{}_{}.{}", provider.id(), short_id, ext);
            let dest = media_dir.join(&filename);
            if let Err(e) = tokio::fs::write(&dest, &bytes).await {
                let err = redact_secrets(
                    &format!("Could not save generated cloud media to workspace: {e}"),
                    &secret_refs,
                );
                registry.finish_failed(&job_id, err);
                return;
            }
            registry.finish_completed(
                &job_id,
                format!("media/{filename}"),
                filename,
                bytes.len() as u64,
            );
        }
        Err(raw_err) => {
            let safe_err = redact_secrets(&raw_err, &secret_refs);
            registry.finish_failed(&job_id, safe_err);
        }
    }
}

/// Execute a cloud image/video generation request with privacy enforcement,
/// single-use per-job paid approval gating, SSRF checks, secret redaction,
/// and `MediaJobRegistry` lifecycle tracking.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn execute_cloud_media(
    home: &Path,
    prefs: &LocalModelsPrefs,
    req: &MediaGenerateRequest,
    privacy: PrivacyLevel,
    workspace: PathBuf,
    registry: Arc<MediaJobRegistry>,
    wait_for_completion: bool,
) -> (StatusCode, Value) {
    execute_cloud_media_with(
        home,
        prefs,
        req,
        privacy,
        workspace,
        registry,
        wait_for_completion,
        CloudMediaTestOptions::default(),
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn execute_cloud_media_with(
    home: &Path,
    prefs: &LocalModelsPrefs,
    req: &MediaGenerateRequest,
    privacy: PrivacyLevel,
    workspace: PathBuf,
    registry: Arc<MediaJobRegistry>,
    wait_for_completion: bool,
    opts: CloudMediaTestOptions,
) -> (StatusCode, Value) {
    // Hard security invariant: Private jobs NEVER go to any cloud provider.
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

    let provider = match select_provider(
        req.cloud_provider.as_deref(),
        req.category,
        home,
        prefs,
        &opts,
    ) {
        Ok(p) => p,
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

    let provider_id = provider.id().to_string();
    let model = provider.model().to_string();
    let estimated_cost = provider.estimated_cost_usd();
    let pricing_note = provider.pricing_note();

    // Paid approval gate: any non-free provider (including unknown cost) requires a valid single-use token.
    if !provider.is_free() {
        let approved = req
            .approval_token
            .as_deref()
            .is_some_and(|tok| {
                try_consume_approval_token(
                    tok,
                    &provider_id,
                    &model,
                    req.category,
                    &req.prompt,
                    estimated_cost,
                )
            });

        if !approved {
            let token = issue_approval_token(
                &provider_id,
                &model,
                req.category,
                &req.prompt,
                estimated_cost,
            );
            let cost_label = match estimated_cost {
                Some(c) => format!("estimated ${c:.2}"),
                None => "paid / unknown cost".to_string(),
            };
            let message = if req.approval_token.is_some() {
                format!(
                    "That approval token was already used, expired, or did not match this request. Re-approve {provider_id} ({model}, {cost_label}) to run."
                )
            } else {
                format!(
                    "Paid cloud media requires your approval before running {provider_id} ({model}, {cost_label}). Re-submit with this single-use approval_token to continue."
                )
            };
            return (
                StatusCode::ACCEPTED,
                json!({
                    "ok": false,
                    "needs_approval": true,
                    "approval_token": token,
                    "provider": provider_id,
                    "model": model,
                    "estimated_cost_usd": estimated_cost,
                    "pricing_note": pricing_note,
                    "message": message,
                }),
            );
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

    if wait_for_completion {
        run_cloud_job_inner(
            provider,
            req.prompt.clone(),
            req.steps,
            workspace,
            Arc::clone(&registry),
            job_id,
            cancel_rx,
            opts,
        )
        .await;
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
    let steps_bg = req.steps;
    let handle = tokio::spawn(async move {
        run_cloud_job_inner(
            provider,
            prompt_bg,
            steps_bg,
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
    (
        StatusCode::OK,
        json!({
            "ok": true,
            "status": current_job.status,
            "job_id": current_job.job_id,
            "provider": provider_id,
            "model": model,
            "model_id": model_label,
            "category": req.category.as_str(),
            "job": current_job,
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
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

    fn sample_req(category: ModelCategory, prompt: &str) -> MediaGenerateRequest {
        MediaGenerateRequest {
            category,
            prompt: prompt.to_string(),
            negative_prompt: String::new(),
            model_id: None,
            width: None,
            height: None,
            length: None,
            steps: None,
            seed: None,
            private: false,
            privacy: Some(PrivacyLevel::Public),
            override_mode: None,
            free_cloud_available: false,
            paid_cloud_available: false,
            hardware: None,
            session: None,
            custom_workflow: None,
            custom_workflow_path: None,
            prompt_node_id: None,
            prompt_input_key: None,
            negative_node_id: None,
            negative_input_key: None,
            seed_node_id: None,
            seed_input_key: None,
            cloud_provider: None,
            approval_token: None,
        }
    }

    #[tokio::test]
    async fn free_cloudflare_image_succeeds_without_approval_and_writes_valid_png() {
        let png_b64 = base64::engine::general_purpose::STANDARD.encode(VALID_PNG);
        let png_b64_c = png_b64.clone();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let app = Router::new().route(
            "/client/v4/accounts/{acct}/ai/run/@cf/black-forest-labs/flux-1-schnell",
            post(move |AxPath(acct): AxPath<String>, headers: HeaderMap| {
                let b64 = png_b64_c.clone();
                async move {
                    assert_eq!(acct, "acct-123");
                    assert_eq!(
                        headers.get("authorization").and_then(|v| v.to_str().ok()),
                        Some("Bearer cf-secret-token")
                    );
                    Json(json!({
                        "success": true,
                        "result": { "image": b64 }
                    }))
                }
            }),
        );
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let tmp = tempfile::tempdir().unwrap();
        let workspace = tmp.path().join("ws");
        std::fs::create_dir_all(&workspace).unwrap();

        let mut prefs = LocalModelsPrefs::default();
        prefs.cloud_media.cloudflare_account_id = Some("acct-123".to_string());
        prefs.cloud_media.cloudflare_api_token = Some("cf-secret-token".to_string());

        let req = sample_req(ModelCategory::Image, "a blue ceramic mug");
        let reg = MediaJobRegistry::new();
        let (st, body) = execute_cloud_media_with(
            tmp.path(),
            &prefs,
            &req,
            PrivacyLevel::Public,
            workspace.clone(),
            Arc::clone(&reg),
            true,
            CloudMediaTestOptions {
                cloudflare_base: Some(format!("http://{addr}")),
                allow_loopback_for_test: true,
                ignore_process_env: true,
                ..Default::default()
            },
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
    async fn paid_providers_require_single_use_approval_and_reject_reuse() {
        let png_b64 = base64::engine::general_purpose::STANDARD.encode(VALID_PNG);
        let data_url = format!("data:image/png;base64,{png_b64}");

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base = format!("http://{addr}");
        let video_dl_url = format!("{base}/downloads/clip.mp4");
        let xai_hits = Arc::new(AtomicUsize::new(0));
        let xai_hits_img = Arc::clone(&xai_hits);
        let xai_poll_count = Arc::new(AtomicUsize::new(0));
        let xai_poll_c = Arc::clone(&xai_poll_count);

        let png_b64_xai = png_b64.clone();
        let png_b64_oai = png_b64.clone();
        let data_url_or = data_url.clone();
        let video_dl_c = video_dl_url.clone();

        let app = Router::new()
            .route(
                "/v1/images/generations",
                post(move || {
                    let b64 = png_b64_xai.clone();
                    let hits = Arc::clone(&xai_hits_img);
                    async move {
                        hits.fetch_add(1, Ordering::SeqCst);
                        Json(json!({ "data": [{ "b64_json": b64 }] }))
                    }
                }),
            )
            .route(
                "/v1/videos/generations",
                post(|| async { Json(json!({ "request_id": "vid-req-99" })) }),
            )
            .route(
                "/v1/videos/{id}",
                get(move |AxPath(id): AxPath<String>| {
                    let polls = Arc::clone(&xai_poll_c);
                    let dl = video_dl_c.clone();
                    async move {
                        assert_eq!(id, "vid-req-99");
                        let n = polls.fetch_add(1, Ordering::SeqCst);
                        if n == 0 {
                            Json(json!({ "status": "processing" }))
                        } else {
                            Json(json!({ "status": "done", "video": { "url": dl } }))
                        }
                    }
                }),
            )
            .route("/downloads/clip.mp4", get(|| async { VALID_MP4 }))
            .route(
                "/api/v1/chat/completions",
                post(move || {
                    let u = data_url_or.clone();
                    async move {
                        Json(json!({
                            "choices": [{
                                "message": {
                                    "images": [{ "image_url": { "url": u } }]
                                }
                            }]
                        }))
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

        let mut prefs = LocalModelsPrefs::default();
        prefs.cloud_media.xai_api_key = Some("xai-test-key-secret".to_string());
        prefs.cloud_media.openrouter_api_key = Some("or-test-key-secret".to_string());
        prefs.cloud_media.openai_compatible_base_url = Some(format!("{base}/oai"));
        prefs.cloud_media.openai_compatible_api_key = Some("oai-test-key-secret".to_string());
        prefs.cloud_media.openai_compatible_model = Some("custom-img-1".to_string());

        let opts = CloudMediaTestOptions {
            xai_base: Some(base.clone()),
            openrouter_base: Some(base.clone()),
            allow_loopback_for_test: true,
            video_poll_interval: Some(Duration::from_millis(10)),
            ignore_process_env: true,
            ..Default::default()
        };

        // 1. xAI image: first call -> 202 needs_approval; second call -> 200 OK; reuse -> 202 rejected.
        let mut req_xai = sample_req(ModelCategory::Image, "sunset over mountains");
        req_xai.cloud_provider = Some("xai".to_string());
        let (st1, body1) = execute_cloud_media_with(
            tmp.path(),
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
        assert_eq!(body1["needs_approval"], true);
        assert_eq!(body1["provider"], "xai");
        assert_eq!(body1["model"], XAI_DEFAULT_IMAGE_MODEL);
        assert_eq!(body1["estimated_cost_usd"], XAI_IMAGE_COST_USD);
        assert_eq!(xai_hits.load(Ordering::SeqCst), 0);
        let token = body1["approval_token"].as_str().unwrap().to_string();

        // Re-call with single-use approval token succeeds.
        req_xai.approval_token = Some(token.clone());
        let (st2, body2) = execute_cloud_media_with(
            tmp.path(),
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

        // Reuse of the SAME approval token MUST be rejected.
        let (st3, body3) = execute_cloud_media_with(
            tmp.path(),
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
        assert_eq!(body3["ok"], false);
        assert_eq!(body3["needs_approval"], true);
        assert_eq!(xai_hits.load(Ordering::SeqCst), 1, "reused token must NOT execute");

        // 2. xAI video: approval -> poll -> download valid MP4.
        let mut req_vid = sample_req(ModelCategory::Video, "gentle ocean waves");
        req_vid.cloud_provider = Some("xai".to_string());
        let (vst1, vbody1) = execute_cloud_media_with(
            tmp.path(),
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
        assert_eq!(vbody1["needs_approval"], true);
        assert_eq!(vbody1["estimated_cost_usd"], XAI_VIDEO_5S_COST_USD);
        req_vid.approval_token = Some(vbody1["approval_token"].as_str().unwrap().to_string());
        let (vst2, vbody2) = execute_cloud_media_with(
            tmp.path(),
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

        // 3. OpenRouter image: approval -> data URL decode.
        let mut req_or = sample_req(ModelCategory::Image, "neon robot");
        req_or.cloud_provider = Some("openrouter".to_string());
        let (ost1, obody1) = execute_cloud_media_with(
            tmp.path(),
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
        assert_eq!(obody1["needs_approval"], true);
        req_or.approval_token = Some(obody1["approval_token"].as_str().unwrap().to_string());
        let (ost2, obody2) = execute_cloud_media_with(
            tmp.path(),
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

        // 4. OpenAI-compatible image: estimated_cost_usd is null ("paid / unknown cost") behind approval.
        let mut req_oai = sample_req(ModelCategory::Image, "retro spaceship");
        req_oai.cloud_provider = Some("openai_compatible".to_string());
        let (cst1, cbody1) = execute_cloud_media_with(
            tmp.path(),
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
        assert_eq!(cbody1["needs_approval"], true);
        assert!(cbody1["estimated_cost_usd"].is_null());
        assert!(cbody1["message"]
            .as_str()
            .unwrap()
            .contains("paid / unknown cost"));
        req_oai.approval_token = Some(cbody1["approval_token"].as_str().unwrap().to_string());
        let (cst2, cbody2) = execute_cloud_media_with(
            tmp.path(),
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
    async fn ssrf_size_limit_magic_bytes_and_key_redaction_enforced() {
        // 1. SSRF blocks metadata, loopback, RFC1918, and non-HTTPS in production mode.
        for bad_url in [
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
            assert!(
                !err.is_empty(),
                "expected SSRF rejection for {bad_url}"
            );
        }

        // 2. Size limit & invalid magic bytes rejected on download.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let secret = "super-secret-api-key-987654321";
        let secret_echo = secret.to_string();
        let app = Router::new()
            .route("/bad-magic", get(|| async { b"<html>not an image</html>".to_vec() }))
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
        let mut prefs = LocalModelsPrefs::default();
        prefs.cloud_media.cloudflare_account_id = Some("acct-secret-id".to_string());
        prefs.cloud_media.cloudflare_api_token = Some(secret.to_string());

        let catalog_json = serde_json::to_string(&providers_response(tmp.path(), &prefs)).unwrap();
        assert!(!catalog_json.contains(secret));
        assert!(!catalog_json.contains("acct-secret-id"));

        let req = sample_req(ModelCategory::Image, "test redaction");
        let reg = MediaJobRegistry::new();
        let (st, body) = execute_cloud_media_with(
            tmp.path(),
            &prefs,
            &req,
            PrivacyLevel::Public,
            ws,
            Arc::clone(&reg),
            true,
            CloudMediaTestOptions {
                cloudflare_base: Some(format!("http://{addr}/echo-secret-error")),
                allow_loopback_for_test: true,
                ignore_process_env: true,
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
    async fn free_ai_stack_dotenv_keys_are_reused_for_openrouter_and_gemini() {
        let tmp = tempfile::tempdir().unwrap();
        let stack_dir = tmp.path().join("free-ai-stack");
        std::fs::create_dir_all(&stack_dir).unwrap();
        std::fs::write(
            stack_dir.join(".env"),
            "OPENROUTER_API_KEY=sk-or-stack-key\nGEMINI_API_KEY=AIzaStackGeminiKey\n",
        )
        .unwrap();

        let prefs = LocalModelsPrefs::default();
        let providers = cloud_media_providers_with(tmp.path(), &prefs, true);
        let or_p = providers.iter().find(|p| p.id == "openrouter").unwrap();
        let gem_p = providers.iter().find(|p| p.id == "gemini").unwrap();
        assert!(or_p.configured);
        assert_eq!(or_p.key_source.as_deref(), Some("free_ai_stack_env"));
        assert!(gem_p.configured);
        assert_eq!(gem_p.key_source.as_deref(), Some("free_ai_stack_env"));

        let serialized = serde_json::to_string(&providers).unwrap();
        assert!(!serialized.contains("sk-or-stack-key"));
        assert!(!serialized.contains("AIzaStackGeminiKey"));
    }
}
