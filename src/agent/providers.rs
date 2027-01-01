use super::*;
#[derive(Clone, Serialize, Deserialize)]
pub struct Provider {
    pub id: String,
    pub name: String,
    pub base_url: String,
    pub model: String,
    pub fast_model: Option<String>,
    pub signup_url: String,
    pub context_window: usize,
    pub requires_key: bool,
    pub requires_account_id: bool,
    pub free: bool,
    pub enabled_by_default: bool,
    pub enabled: bool,
    pub allows_explicit: bool,
    pub is_local: bool,
    pub daily_token_limit: Option<u64>,
    pub daily_request_limit: Option<u64>,
    #[serde(skip)]
    pub key: String,
    pub account_id: String,
}
pub fn defaults() -> Vec<Provider> {
    [
        (
            "kilo",
            "Kilo AI Gateway",
            "https://ai-gateway.kilo.ai/api/v1",
            "kilo-auto/free",
            "https://kilo.ai/docs/gateway/models-and-providers",
            128,
            false,
        ),
        (
            "munito",
            "Munito AI",
            "https://api.munito.ai/v1",
            "deepseek-v4.1-flash",
            "https://docs.munito.ai/rate-limits",
            256,
            true,
        ),
        (
            "dl_new",
            "DL.new",
            "https://api.dl.new/v1",
            "deepseek-v4.1-flash-1214",
            "https://dl.new/free",
            128,
            true,
        ),
        (
            "gemini",
            "Google Gemini API",
            "https://generativelanguage.googleapis.com/v1beta/openai",
            "gemini-2.5-flash",
            "https://aistudio.google.com/apikey",
            1000,
            false,
        ),
        (
            "cloudflare",
            "Cloudflare Workers AI",
            "https://api.cloudflare.com/client/v4/accounts/{account_id}/ai/v1",
            "@cf/meta/llama-3.3-70b-instruct-fp8-fast",
            "https://dash.cloudflare.com/?to=/:account/ai/workers-ai",
            128,
            false,
        ),
        (
            "requesty",
            "Requesty",
            "https://router.requesty.ai/v1",
            "google/gemma-4-31b-it",
            "https://www.requesty.ai/pricing",
            128,
            false,
        ),
        (
            "groq",
            "Groq",
            "https://api.groq.com/openai/v1",
            "openai/gpt-oss-120b",
            "https://console.groq.com/keys",
            128,
            false,
        ),
        (
            "openrouter",
            "OpenRouter :free",
            "https://openrouter.ai/api/v1",
            "openrouter/free",
            "https://openrouter.ai/keys",
            128,
            true,
        ),
        (
            "vaaya",
            "Vaaya",
            "https://vaaya.ai/api/llm/v1",
            "vaaya/free",
            "https://vaaya.ai/free-llm-api",
            128,
            true,
        ),
        (
            "wireseal",
            "Wireseal",
            "https://api.wireseal.dev/v1",
            "deepseek-v4.1-flash",
            "https://wireseal.dev/free/deepseek-api",
            128,
            true,
        ),
        (
            "ollama",
            "Local Ollama",
            "http://127.0.0.1:11434/v1",
            "",
            "",
            32,
            true,
        ),
        (
            "lmstudio",
            "Local LM Studio",
            "http://127.0.0.1:1234/v1",
            "",
            "",
            32,
            true,
        ),
        (
            "pollinations",
            "Pollinations",
            "https://text.pollinations.ai/openai",
            "openai",
            "https://pollinations.ai",
            4,
            true,
        ),
    ]
    .into_iter()
    .map(|(id, name, url, model, signup, n, explicit)| {
        let local = matches!(id, "ollama" | "lmstudio");
        Provider {
            id: id.into(),
            name: name.into(),
            base_url: url.into(),
            model: model.into(),
            signup_url: signup.into(),
            context_window: n * 1000,
            allows_explicit: explicit,
            is_local: local,
            requires_key: !local && !matches!(id, "kilo" | "pollinations"),
            requires_account_id: id == "cloudflare",
            free: true,
            enabled: id != "wireseal",
            enabled_by_default: id != "wireseal",
            key: String::new(),
            account_id: String::new(),
            fast_model: match id {
                "groq" => Some("openai/gpt-oss-20b".into()),
                "gemini" => Some("gemini-2.5-flash-lite".into()),
                _ => None,
            },
            daily_request_limit: match id {
                "requesty" => Some(200),
                "groq" => Some(100),
                "openrouter" => Some(50),
                _ => None,
            },
            daily_token_limit: match id {
                "munito" => Some(1000000),
                "groq" | "vaaya" => Some(200000),
                _ => None,
            },
        }
    })
    .collect()
}
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub allow_paid: bool,
    pub providers: std::collections::BTreeMap<String, Value>,
}
pub(super) fn key_tip(ps: &[Provider]) -> Option<&'static str> {
    let mut no_key = false;
    for p in ps.iter().filter(|p| p.enabled) {
        if !p.key.is_empty() && (!p.requires_account_id || !p.account_id.is_empty()) {
            return None;
        }
        no_key |= !p.requires_key;
    }
    no_key.then_some("Add one free key (OpenRouter, Gemini or Groq) so jobs don't stop when the free no-key model is busy")
}

impl Settings {
    pub fn read(home: &Path) -> Result<Self> {
        load(&home.join("agent_providers.json"))
    }
    pub async fn resolve(&self) -> Vec<Provider> {
        let mut ps = defaults();
        for p in &mut ps {
            if let Some(v) = self.providers.get(&p.id) {
                if !p.is_local {
                    let official = v["base_url"].as_str().is_none_or(|url| {
                        url.is_empty() || url.trim_end_matches('/') == p.base_url
                    });
                    p.free &= official && v["model"].as_str().is_none_or(|model| {
                        model.is_empty() || model == p.model
                            || (p.id == "openrouter" && model.ends_with(":free"))
                    });
                }
                for (field, out) in [
                    ("api_key", &mut p.key),
                    ("account_id", &mut p.account_id),
                    ("base_url", &mut p.base_url),
                    ("model", &mut p.model),
                ] {
                    if let Some(s) = v[field].as_str().filter(|s| !s.is_empty()) {
                        *out = s.into()
                    }
                }
                p.enabled = v["enabled"].as_bool().unwrap_or(p.enabled);
                if v["model"].as_str().is_some_and(|s| !s.is_empty()) {
                    p.fast_model = None;
                }
            }
            if p.is_local && p.enabled {
                let (url, ptr) = if p.id == "ollama" {
                    (
                        format!("{}/api/tags", p.base_url.trim_end_matches("/v1")),
                        "/models/0/name",
                    )
                } else {
                    (format!("{}/models", p.base_url), "/data/0/id")
                };
                let detected = async {
                    reqwest::Client::new()
                        .get(url)
                        .timeout(Duration::from_millis(400))
                        .send()
                        .await
                        .ok()?
                        .json::<Value>()
                        .await
                        .ok()?
                        .pointer(ptr)?
                        .as_str()
                        .map(String::from)
                }
                .await;
                if let Some(m) = detected {
                    if p.model.is_empty() {
                        p.model = m
                    }
                } else {
                    p.enabled = false
                }
            }
        }
        ps
    }
    pub async fn public(&self) -> Value {
        let mut list = vec![];
        let ps = self.resolve().await;
        let tip = key_tip(&ps);
        for p in ps {
            let mut v = json!(p);
            v["configured_enabled"] = json!(self
                .providers
                .get(&p.id)
                .and_then(|x| x["enabled"].as_bool())
                .unwrap_or(p.enabled_by_default));
            v["has_key"] = json!(!p.key.is_empty());
            v["key_hint"] = json!((p.key.chars().count() > 4).then(|| p
                .key
                .chars()
                .skip(p.key.chars().count() - 4)
                .collect::<String>()));
            list.push(v)
        }
        json!({"key_tip":tip,"allow_paid":self.allow_paid,"providers":list})
    }
}
#[derive(Clone, Copy, PartialEq)]
pub enum TaskKind {
    Plan,
    Code,
    Summarize,
    Fast,
}
#[derive(Default, Serialize, Deserialize)]
pub struct Health {
    pub day: String,
    pub requests: u64,
    pub tokens: u64,
    pub cooldown_until_ms: u64,
}
impl Health {
    pub fn refresh(&mut self) {
        let day = chrono::Utc::now().date_naive().to_string();
        if self.day != day {
            self.day = day;
            self.requests = 0;
            self.tokens = 0
        }
    }
    pub fn cooldown(&mut self, status: u16, retry: Option<u64>) {
        let time = now();
        let day_ms = 86_400_000;
        self.cooldown_until_ms = if status == 402 {
            (time / day_ms + 1) * day_ms
        } else {
            time.saturating_add(retry.unwrap_or(60).saturating_mul(1000))
        };
    }
}
impl Provider {
    pub fn select(
        &self,
        h: &mut Health,
        kind: TaskKind,
        min: usize,
        paid: bool,
        explicit: bool,
    ) -> Option<String> {
        h.refresh();
        if !self.enabled
            || self.requires_key && self.key.is_empty()
            || self.requires_account_id && self.account_id.is_empty()
            || !self.free && !paid
            || explicit && !self.allows_explicit
            || self.context_window < min
            || h.cooldown_until_ms > now()
            || self.daily_request_limit.is_some_and(|n| h.requests >= n)
            || self.daily_token_limit.is_some_and(|n| h.tokens >= n)
        {
            return None;
        }
        Some(
            if matches!(kind, TaskKind::Fast | TaskKind::Summarize) {
                self.fast_model.as_ref().unwrap_or(&self.model)
            } else {
                &self.model
            }
            .clone(),
        )
    }
}
pub fn is_refusal_response(status: u16, v: &Value) -> bool {
    let c = &v["choices"][0];
    let s = c["message"]["content"]
        .as_str()
        .unwrap_or("")
        .to_lowercase();
    status == 400
        && [
            "content_filter",
            "content policy",
            "content_policy",
            "safety",
        ]
        .iter()
        .any(|x| v.to_string().to_lowercase().contains(x))
        || c["message"]["refusal"].as_str().is_some_and(|r| !r.is_empty())
        || c["finish_reason"] == "content_filter"
        || s.len() < 600
            && [
                "i can't assist",
                "i cannot assist",
                "i can't help",
                "i cannot help",
                "i’m unable to",
                "i can't comply",
                "i cannot comply",
                "i can’t help",
                "i'm unable to",
            ]
            .iter()
            .any(|x| s.contains(x))
}
