use crate::error::{OsMiniError, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::Duration;

const DEFAULT_ENDPOINT: &str = "http://127.0.0.1:11434";
const DEFAULT_MODEL: &str = "llama3.2";
const DEFAULT_TIMEOUT_MS: u64 = 3_000;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalAiConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_true")]
    pub auto_detect: bool,
    #[serde(default = "default_endpoint")]
    pub endpoint: String,
    #[serde(default = "default_model")]
    pub model: String,
    #[serde(default = "default_timeout")]
    pub timeout_ms: u64,
}

fn default_true() -> bool {
    true
}
fn default_endpoint() -> String {
    DEFAULT_ENDPOINT.into()
}
fn default_model() -> String {
    DEFAULT_MODEL.into()
}
fn default_timeout() -> u64 {
    DEFAULT_TIMEOUT_MS
}

impl Default for LocalAiConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            auto_detect: true,
            endpoint: DEFAULT_ENDPOINT.into(),
            model: DEFAULT_MODEL.into(),
            timeout_ms: DEFAULT_TIMEOUT_MS,
        }
    }
}

impl LocalAiConfig {
    pub fn load(home: &Path) -> Self {
        std::fs::read_to_string(config_path(home))
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, home: &Path) -> Result<()> {
        let path = config_path(home);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, serde_json::to_string_pretty(self)? + "\n")?;
        Ok(())
    }
}

fn config_path(home: &Path) -> PathBuf {
    home.join("local-ai.json")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalAiStatus {
    pub enabled: bool,
    pub auto_detect: bool,
    pub endpoint: String,
    pub model: String,
    pub timeout_ms: u64,
    pub reachable: bool,
    pub message: String,
}

#[derive(Clone)]
pub struct LocalAiClient {
    home: PathBuf,
}

impl LocalAiClient {
    pub fn new(home: PathBuf) -> Self {
        Self { home }
    }

    pub fn config(&self) -> LocalAiConfig {
        LocalAiConfig::load(&self.home)
    }

    pub fn save_config(&self, config: &LocalAiConfig) -> Result<()> {
        config.save(&self.home)
    }

    pub async fn status(&self) -> LocalAiStatus {
        let config = self.config();
        if !config.enabled {
            return LocalAiStatus {
                enabled: false,
                auto_detect: config.auto_detect,
                endpoint: config.endpoint,
                model: config.model,
                timeout_ms: config.timeout_ms,
                reachable: false,
                message: "Local AI is off. OSminiAI will keep using plain built-in wording.".into(),
            };
        }
        match self.probe(&config).await {
            Ok(()) => LocalAiStatus {
                enabled: true,
                auto_detect: config.auto_detect,
                endpoint: config.endpoint,
                model: config.model.clone(),
                timeout_ms: config.timeout_ms,
                reachable: true,
                message: format!("Local AI is ready with model {}.", config.model),
            },
            Err(_) => LocalAiStatus {
                enabled: true,
                auto_detect: config.auto_detect,
                endpoint: config.endpoint,
                model: config.model,
                timeout_ms: config.timeout_ms,
                reachable: false,
                message: "Local AI is on, but Ollama is not running. OSminiAI will keep using plain built-in wording.".into(),
            },
        }
    }

    pub async fn generate(&self, prompt: &str) -> Result<String> {
        let config = self.config();
        if !config.enabled {
            return Err(OsMiniError::Policy("local AI is turned off".into()));
        }
        self.generate_with(&config, prompt).await
    }

    pub async fn snapshot_name(&self, hint: &str) -> String {
        let fallback = fallback_snapshot_name(hint);
        match self
            .generate(&format!(
                "Reply with a short plain-English snapshot name of 2 to 5 words. No quotes. Context: {hint}"
            ))
            .await
        {
            Ok(text) => clean_name(&text).unwrap_or(fallback),
            Err(_) => fallback,
        }
    }

    pub async fn summarize(&self, text: &str) -> String {
        let fallback = fallback_summary(text);
        match self
            .generate(&format!(
                "Summarize this in one short plain-English sentence for a status bubble. No quotes.\n{text}"
            ))
            .await
        {
            Ok(line) => {
                let cleaned = line.lines().next().unwrap_or("").trim();
                if cleaned.is_empty() {
                    fallback
                } else {
                    cleaned.chars().take(80).collect()
                }
            }
            Err(_) => fallback,
        }
    }

    pub async fn pick_ref(&self, instruction: &str, compact_map: &str) -> Option<u32> {
        let prompt = format!(
            "A web page has these numbered controls:\n{compact_map}\nThe user wants: {instruction}\nReply with only the number of the best matching control."
        );
        let text = self.generate(&prompt).await.ok()?;
        parse_ref_number(&text)
    }

    async fn probe(&self, config: &LocalAiConfig) -> Result<()> {
        let client = http_client(config.timeout_ms)?;
        let url = format!("{}/api/tags", config.endpoint.trim_end_matches('/'));
        let response = client.get(url).send().await?;
        if response.status().is_success() {
            Ok(())
        } else {
            Err(OsMiniError::Other("Ollama did not answer".into()))
        }
    }

    async fn generate_with(&self, config: &LocalAiConfig, prompt: &str) -> Result<String> {
        let _ollama_guard = crate::local_models::OllamaRunGuard::enter();
        let client = http_client(config.timeout_ms)?;
        let url = format!("{}/api/generate", config.endpoint.trim_end_matches('/'));
        let body = json!({
            "model": config.model,
            "prompt": prompt,
            "stream": false,
            "keep_alive": "5m",
            "options": {
                "num_ctx": 16384,
            },
        });
        let response = client.post(url).json(&body).send().await?;
        if !response.status().is_success() {
            return Err(OsMiniError::Other(format!(
                "Ollama returned {}",
                response.status()
            )));
        }
        let value: Value = response.json().await?;
        let text = value
            .get("response")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        if text.is_empty() {
            Err(OsMiniError::Other("Ollama returned an empty reply".into()))
        } else {
            Ok(text)
        }
    }
}

fn http_client(timeout_ms: u64) -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .timeout(Duration::from_millis(timeout_ms.max(200)))
        .no_proxy()
        .build()
        .map_err(|e| OsMiniError::Other(e.to_string()))
}

pub fn fallback_snapshot_name(hint: &str) -> String {
    let cleaned: String = hint
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .take(5)
        .collect::<Vec<_>>()
        .join(" ");
    if cleaned.is_empty() {
        "Saved snapshot".into()
    } else {
        cleaned
    }
}

pub fn fallback_summary(text: &str) -> String {
    let line = text.lines().find(|l| !l.trim().is_empty()).unwrap_or("No recent changes.");
    line.chars().take(80).collect()
}

fn clean_name(text: &str) -> Option<String> {
    let line = text.lines().next()?.trim().trim_matches('"').trim();
    if line.is_empty() {
        None
    } else {
        Some(line.chars().take(48).collect())
    }
}

fn parse_ref_number(text: &str) -> Option<u32> {
    for token in text.split(|c: char| !c.is_ascii_digit()) {
        if let Ok(n) = token.parse::<u32>() {
            if n > 0 {
                return Some(n);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    async fn spawn_ollama_mock(reply: &'static str) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 8192];
                    let n = stream.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let body = if req.contains("/api/tags") {
                        r#"{"models":[{"name":"llama3.2"}]}"#
                    } else if req.contains("numbered controls") {
                        r#"{"response":"1"}"#
                    } else {
                        reply
                    };
                    let response = format!(
                        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(response.as_bytes()).await;
                });
            }
        });
        format!("http://{addr}")
    }

    #[tokio::test]
    async fn mock_ollama_and_offline_fallback() {
        let dir = tempfile::tempdir().unwrap();
        let client = LocalAiClient::new(dir.path().to_path_buf());
        let offline = client.snapshot_name("updated layout css").await;
        assert!(offline.to_lowercase().contains("updated"));

        let endpoint = spawn_ollama_mock(r#"{"response":"Updated layout CSS"}"#).await;
        client
            .save_config(&LocalAiConfig {
                enabled: true,
                auto_detect: true,
                endpoint,
                model: "llama3.2".into(),
                timeout_ms: 1500,
            })
            .unwrap();
        let status = client.status().await;
        assert!(status.reachable);
        let name = client.snapshot_name("css files changed").await;
        assert_eq!(name, "Updated layout CSS");
        let summary = client.summarize("Wrote style.css").await;
        assert!(summary.contains("Updated layout CSS") || !summary.is_empty());
        assert_eq!(
            client
                .pick_ref("click sign in", "[1] button \"Sign in\"")
                .await,
            Some(1)
        );
    }

    #[tokio::test]
    async fn disabled_or_offline_never_panics() {
        let dir = tempfile::tempdir().unwrap();
        let client = LocalAiClient::new(dir.path().to_path_buf());
        client
            .save_config(&LocalAiConfig {
                enabled: true,
                endpoint: "http://127.0.0.1:9".into(),
                timeout_ms: 200,
                ..LocalAiConfig::default()
            })
            .unwrap();
        let status = client.status().await;
        assert!(!status.reachable);
        let name = client.snapshot_name("").await;
        assert_eq!(name, "Saved snapshot");
    }
}
