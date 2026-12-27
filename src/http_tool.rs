use crate::config::HttpPolicy;
use crate::error::{OsMiniError, Result};
use crate::transfer;
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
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

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct BinaryOptions {
    pub body_base64: Option<String>,
    pub body_file: Option<String>,
    pub response_base64: bool,
    pub save_to: Option<String>,
}

impl BinaryOptions {
    pub(crate) fn body(
        &self,
        req: &HttpRequest,
        read: impl FnOnce(&str) -> Result<Vec<u8>>,
    ) -> Result<Option<Vec<u8>>> {
        let body = match (&req.body, &self.body_base64, &self.body_file) {
            (None, None, None) => return Ok(None),
            (Some(b), None, None) => b.as_bytes().to_vec(),
            (None, Some(b), None) => {
                transfer::check(b.len(), transfer::MAX.div_ceil(3) * 4)?;
                STANDARD
                    .decode(b)
                    .map_err(|e| OsMiniError::Invalid(e.to_string()))?
            }
            (None, None, Some(p)) => read(p)?,
            _ => return Err(OsMiniError::Invalid("choose one request body".into())),
        };
        transfer::check(body.len(), transfer::MAX)?;
        Ok(Some(body))
    }
}

#[derive(Clone)]
pub struct HttpTool {
    client: reqwest::Client,
    policy: HttpPolicy,
}

impl HttpTool {
    pub fn new(policy: &HttpPolicy) -> Result<Self> {
        let rules = policy.clone();
        let client = reqwest::Client::builder()
            .timeout(Duration::from_millis(policy.timeout_ms.max(1)))
            .redirect(reqwest::redirect::Policy::custom(move |attempt| {
                if attempt.previous().len() > rules.max_redirects
                    || check_url_policy(&rules, attempt.url().as_str()).is_err()
                {
                    attempt.error("redirect blocked by HTTP policy")
                } else {
                    attempt.follow()
                }
            }))
            .user_agent("osminiai/1.0")
            .build()?;
        Ok(Self {
            client,
            policy: policy.clone(),
        })
    }

    pub async fn fetch(&self, policy: &HttpPolicy, req: HttpRequest) -> Result<HttpResponse> {
        let opts = BinaryOptions::default();
        let body = opts.body(&req, |_| unreachable!())?;
        Ok(self
            .transfer(policy, req, &opts, body, Default::default())
            .await?
            .0)
    }

    pub(crate) async fn transfer(
        &self,
        policy: &HttpPolicy,
        req: HttpRequest,
        opts: &BinaryOptions,
        body: Option<Vec<u8>>,
        secrets: crate::secrets::Store,
    ) -> Result<(HttpResponse, Vec<u8>)> {
        check_url_policy(policy, &req.url)?;
        let url = reqwest::Url::parse(&req.url)
            .map_err(|_| OsMiniError::Invalid("invalid URL".into()))?;
        let origin = url.origin().ascii_serialization();
        let bound = secrets.bindings("header", &origin).next().is_some();
        let client = if bound {
            if req.headers.keys().any(|k| {
                matches!(
                    k.to_ascii_lowercase().as_str(),
                    "host" | "content-length" | "transfer-encoding"
                )
            }) || !url.username().is_empty()
                || url.password().is_some()
            {
                return Err(OsMiniError::Policy(
                    "conflicting HTTP routing headers or credentials".into(),
                ));
            }
            reqwest::Client::builder()
                .timeout(Duration::from_millis(policy.timeout_ms.max(1)))
                .redirect(reqwest::redirect::Policy::none())
                .no_proxy()
                .build()?
        } else if self.policy.allow_domains == policy.allow_domains
            && self.policy.block_domains == policy.block_domains
            && self.policy.max_redirects == policy.max_redirects
            && self.policy.timeout_ms == policy.timeout_ms
        {
            self.client.clone()
        } else {
            Self::new(policy)?.client
        };
        let method = reqwest::Method::from_bytes(req.method.to_ascii_uppercase().as_bytes())
            .map_err(|e| OsMiniError::Invalid(e.to_string()))?;
        let mut builder = client.request(method, &req.url);
        for (k, v) in &req.headers {
            if !secrets
                .bindings("header", &origin)
                .any(|(key, _)| key.eq_ignore_ascii_case(k))
            {
                builder = builder.header(k, v);
            }
        }
        for (key, value) in secrets.bindings("header", &origin) {
            builder = builder.header(key, value);
        }
        if let Some(body) = body {
            builder = builder.body(body);
        }
        builder = builder.header("x-osminiai-agent", "1");
        let mut response = builder.send().await?;
        let status = response.status().as_u16();
        let mut headers = HashMap::new();
        for (k, v) in response.headers() {
            if let Ok(val) = v.to_str() {
                headers.insert(secrets.text(k.as_str()), secrets.text(val));
            }
        }
        let limit = policy.max_response_bytes;
        let mut bytes = Vec::new();
        let mut truncated = false;
        while let Some(chunk) = response.chunk().await? {
            let n = chunk.len().min(limit - bytes.len());
            bytes.extend_from_slice(&chunk[..n]);
            if n < chunk.len() {
                truncated = true;
                break;
            }
        }
        if truncated && opts.save_to.is_some() {
            return Err(OsMiniError::Limit(format!(
                "response exceeds {limit} bytes"
            )));
        }
        let bytes = secrets.filter(&mut bytes, !truncated);
        let body = if opts.response_base64 {
            STANDARD.encode(&bytes)
        } else {
            String::from_utf8_lossy(&bytes).into_owned()
        };
        let text = if req.extract_text && !opts.response_base64 {
            Some(secrets.text(&html_to_text(&body)))
        } else {
            None
        };
        Ok((
            HttpResponse {
                status,
                headers,
                body,
                text,
                truncated,
                bytes: bytes.len(),
            },
            bytes,
        ))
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
