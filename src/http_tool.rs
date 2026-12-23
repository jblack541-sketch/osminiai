use crate::config::HttpPolicy;
use crate::error::{OsMiniError, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HttpRequest {
    pub method: String,
    pub url: String,
    pub headers: HashMap<String, String>,
    pub body: Option<String>,
    pub extract_text: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HttpResponse {
    pub status: u16,
    pub headers: HashMap<String, String>,
    pub body: String,
    pub text: Option<String>,
    pub truncated: bool,
    pub bytes: usize,
}

#[derive(Clone)]
pub struct HttpTool {
    timeout_ms: u64,
    max_redirects: usize,
    client: Arc<OnceLock<std::result::Result<reqwest::Client, String>>>,
}

impl HttpTool {
    pub fn new(policy: &HttpPolicy) -> Result<Self> {
        Ok(Self {
            timeout_ms: policy.timeout_ms.max(1),
            max_redirects: policy.max_redirects,
            client: Arc::new(OnceLock::new()),
        })
    }

    fn client(&self) -> Result<&reqwest::Client> {
        self.client
            .get_or_init(|| {
                reqwest::Client::builder()
                    .timeout(Duration::from_millis(self.timeout_ms))
                    .redirect(reqwest::redirect::Policy::limited(self.max_redirects))
                    .user_agent("osminiai/1.0")
                    .build()
                    .map_err(|e| e.to_string())
            })
            .as_ref()
            .map_err(|e| OsMiniError::Other(e.clone()))
    }

    pub async fn fetch(&self, policy: &HttpPolicy, req: HttpRequest) -> Result<HttpResponse> {
        check_url_policy(policy, &req.url)?;
        let method = reqwest::Method::from_bytes(req.method.to_ascii_uppercase().as_bytes())
            .map_err(|e| OsMiniError::Invalid(e.to_string()))?;
        let mut builder = self.client()?.request(method, &req.url);
        for (k, v) in &req.headers {
            builder = builder.header(k, v);
        }
        if let Some(body) = &req.body {
            builder = builder.body(body.clone());
        }
        let response = builder.send().await?;
        let status = response.status().as_u16();
        let mut headers = HashMap::new();
        for (k, v) in response.headers() {
            if let Ok(val) = v.to_str() {
                headers.insert(k.to_string(), val.to_string());
            }
        }
        let bytes = response.bytes().await?;
        let truncated = bytes.len() > policy.max_response_bytes;
        let slice = if truncated {
            &bytes[..policy.max_response_bytes]
        } else {
            &bytes
        };
        let body = String::from_utf8_lossy(slice).into_owned();
        let text = if req.extract_text {
            Some(html_to_text(&body))
        } else {
            None
        };
        Ok(HttpResponse {
            status,
            headers,
            body,
            text,
            truncated,
            bytes: slice.len(),
        })
    }
}

pub fn check_url_policy(policy: &HttpPolicy, url: &str) -> Result<()> {
    let parsed = reqwest::Url::parse(url).map_err(|e| OsMiniError::Invalid(e.to_string()))?;
    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        return Err(OsMiniError::Policy(format!(
            "scheme '{}' is not allowed",
            parsed.scheme()
        )));
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| OsMiniError::Invalid("URL missing host".into()))?
        .to_ascii_lowercase();
    if policy
        .block_domains
        .iter()
        .any(|d| domain_matches(&host, d))
    {
        return Err(OsMiniError::Policy(format!("domain '{host}' is blocked")));
    }
    let allowed = policy.allow_domains.is_empty()
        || policy
            .allow_domains
            .iter()
            .any(|d| d == "*" || domain_matches(&host, d));
    if !allowed {
        return Err(OsMiniError::Policy(format!(
            "domain '{host}' is not on the allowlist"
        )));
    }
    Ok(())
}

fn domain_matches(host: &str, pattern: &str) -> bool {
    let pattern = pattern.trim().to_ascii_lowercase();
    if pattern == "*" {
        return true;
    }
    if let Some(suffix) = pattern.strip_prefix("*.") {
        return host == suffix || host.ends_with(&format!(".{suffix}"));
    }
    host == pattern
}

pub fn html_to_text(input: &str) -> String {
    let looks_html = input.contains('<') && input.contains('>');
    if !looks_html {
        return input.to_string();
    }
    match html2text::from_read(input.as_bytes(), 100) {
        Ok(text) => text,
        Err(_) => strip_tags(input),
    }
}

fn strip_tags(input: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for c in input.chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::HttpPolicy;

    #[test]
    fn policy_allows_and_blocks() {
        let mut policy = HttpPolicy {
            allow_domains: vec!["example.com".into(), "127.0.0.1".into()],
            block_domains: vec!["evil.test".into()],
            ..HttpPolicy::default()
        };
        assert!(check_url_policy(&policy, "https://example.com/x").is_ok());
        assert!(check_url_policy(&policy, "http://127.0.0.1:9/").is_ok());
        assert!(check_url_policy(&policy, "https://other.com").is_err());
        policy.allow_domains = vec!["*".into()];
        policy.block_domains = vec!["evil.test".into()];
        assert!(check_url_policy(&policy, "https://evil.test").is_err());
        assert!(check_url_policy(&policy, "file:///etc/passwd").is_err());
    }

    #[test]
    fn extracts_html_text() {
        let text = html_to_text("<html><body><h1>Hello</h1><p>Agent</p></body></html>");
        assert!(text.to_lowercase().contains("hello"));
        assert!(text.to_lowercase().contains("agent"));
    }
}
