//! Request overrides (`override_urls` / `route`): serve matching URLs from a
//! local file through CDP Fetch interception, like Playwright `page.route`.
use super::*;

/// Largest single override body. Bodies travel base64-encoded over the CDP websocket.
pub const MAX_OVERRIDE_BYTES: usize = 32 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UrlOverride {
    pub body: Option<String>,
    pub content_type: Option<String>,
    pub pattern: String,
    pub path: String,
    pub status: u16,
    pub headers: Vec<Value>,
}

/// An override with its file already read, ready to fulfill requests.
#[derive(Debug, Clone)]
pub struct LoadedOverride {
    pub pattern: String,
    pub path: String,
    pub status: u16,
    pub headers: Vec<Value>,
    pub content_type: String,
    regex: Option<regex_automata::meta::Regex>,
    pub body_b64: String,
}

impl LoadedOverride {
    fn response_headers(&self) -> Vec<Value> {
        let mut headers = self.headers.clone();
        for (name, value) in [
            ("Content-Type", self.content_type.as_str()),
            ("Cache-Control", "no-store"),
            ("Access-Control-Allow-Origin", "*"),
            ("X-Osminiai-Override", "1"),
        ] {
            if !headers.iter().any(|h| {
                h["name"]
                    .as_str()
                    .unwrap_or_default()
                    .eq_ignore_ascii_case(name)
            }) {
                headers.push(json!({"name":name,"value":value}));
            }
        }
        headers
    }
    pub fn new(rule: &UrlOverride, bytes: &[u8]) -> Result<Self> {
        if bytes.len() > MAX_OVERRIDE_BYTES {
            return Err(OsMiniError::Limit(format!(
                "override file {} exceeds {MAX_OVERRIDE_BYTES} bytes",
                rule.path
            )));
        }
        Ok(Self {
            pattern: rule.pattern.clone(),
            path: rule.path.clone(),
            status: rule.status,
            headers: rule.headers.clone(),
            regex: rule
                .pattern
                .strip_prefix("regex:")
                .map(regex_automata::meta::Regex::new)
                .transpose()
                .map_err(|e| invalid(e.to_string()))?,
            content_type: rule
                .content_type
                .clone()
                .unwrap_or_else(|| content_type_for(&rule.path).into()),
            body_b64: base64::engine::general_purpose::STANDARD.encode(bytes),
        })
    }
}

fn invalid(msg: impl Into<String>) -> OsMiniError {
    OsMiniError::Invalid(msg.into())
}

fn rule(pattern: &str, path: &str) -> Result<UrlOverride> {
    let (pattern, path) = (pattern.trim(), path.trim());
    if pattern.is_empty() || path.is_empty() {
        return Err(invalid("override_urls entries need a non-empty pattern and path"));
    }
    if pattern.contains(['\r', '\n', '\0']) || path.contains(['\r', '\n', '\0']) {
        return Err(invalid("override_urls entries cannot contain control characters"));
    }
    Ok(UrlOverride {
        pattern: pattern.into(),
        path: path.into(),
        body: None,
        status: 200,
        headers: vec![],
        content_type: None,
    })
}

/// Parse one CLI value `pattern=path`. The split is on the last `=` so URL
/// patterns with query strings (`?a=b`) still work.
pub fn parse_override_spec(spec: &str) -> Result<UrlOverride> {
    let (pattern, path) = spec
        .rsplit_once('=')
        .ok_or_else(|| invalid(format!("override {spec:?} must be pattern=path")))?;
    rule(pattern, path)
}

fn parse_value(raw: &Value, out: &mut Vec<UrlOverride>) -> Result<()> {
    match raw {
        Value::Null => {}
        Value::String(spec) => out.push(parse_override_spec(spec)?),
        Value::Array(items) => {
            for item in items {
                match item {
                    Value::Object(obj) => {
                        let field = |name: &str| obj.get(name).and_then(Value::as_str);
                        let pattern = field("pattern").or_else(|| field("url"));
                        let path = field("path").or_else(|| field("file"));
                        let pattern = pattern.ok_or_else(|| invalid("missing route pattern"))?;
                        let body = field("body");
                        if path.is_some() == body.is_some() {
                            return Err(invalid("route needs exactly one path or body"));
                        }
                        let mut r = rule(pattern, path.unwrap_or("inline.txt"))?;
                        r.body = body.map(str::to_owned);
                        if let Some(status) = obj.get("status") {
                            r.status = status
                                .as_u64()
                                .filter(|v| (100..=599).contains(v))
                                .ok_or_else(|| invalid("invalid HTTP status"))?
                                as u16;
                        }
                        r.content_type = field("content_type").map(str::to_owned);
                        if let Some(headers) = obj.get("headers") {
                            for (name, v) in headers
                                .as_object()
                                .ok_or_else(|| invalid("expected headers object"))?
                            {
                                let value = v
                                    .as_str()
                                    .ok_or_else(|| invalid("expected header string"))?;
                                if name.is_empty()
                                    || name.contains([':', ' ', '\r', '\n', '\0'])
                                    || value.contains(['\r', '\n', '\0'])
                                {
                                    return Err(invalid("invalid header"));
                                }
                                if name.eq_ignore_ascii_case("content-type") {
                                    r.content_type = Some(value.into());
                                } else {
                                    r.headers.push(json!({"name":name,"value":value}));
                                }
                            }
                        }
                        if r.content_type
                            .as_deref()
                            .is_some_and(|v| v.contains(['\r', '\n', '\0']))
                        {
                            return Err(invalid("invalid content type"));
                        }
                        out.push(r);
                    }
                    Value::String(spec) => out.push(parse_override_spec(spec)?),
                    _ => return Err(invalid("override_urls array items must be objects")),
                }
            }
        }
        Value::Object(map) => {
            for (pattern, path) in map {
                let path = path
                    .as_str()
                    .ok_or_else(|| invalid("override_urls map values must be path strings"))?;
                out.push(rule(pattern, path)?);
            }
        }
        _ => {
            return Err(invalid(
                "override_urls expects an array of {pattern, path} or an object of pattern to path",
            ))
        }
    }
    Ok(())
}

/// Read `override_urls` and its alias `route` from tool arguments.
/// A later rule with the same pattern replaces the earlier one.
pub fn parse_overrides(args: &Value) -> Result<Vec<UrlOverride>> {
    let mut found = Vec::new();
    for key in ["override_urls", "route", "routes", "overrides", "intercept"] {
        if let Some(raw) = args.get(key) {
            parse_value(raw, &mut found)?;
        }
    }
    let mut rules: Vec<UrlOverride> = Vec::new();
    for item in found {
        rules.retain(|r| r.pattern != item.pattern);
        rules.push(item);
    }
    Ok(rules)
}

/// CDP Fetch `urlPattern` semantics: `*` matches any run, `?` one character,
/// and a backslash escapes the next character.
pub fn url_pattern_matches(pattern: &str, url: &str) -> bool {
    if let Some(prefix) = pattern.strip_prefix("prefix:") {
        return url.starts_with(prefix);
    }
    if let Some(part) = pattern.strip_prefix("contains:") {
        return url.contains(part);
    }
    let p: Vec<char> = pattern.chars().collect();
    let s: Vec<char> = url.chars().collect();
    let (mut pi, mut si) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while si < s.len() {
        if pi < p.len() {
            match p[pi] {
                '*' => {
                    star = Some((pi, si));
                    pi += 1;
                    continue;
                }
                '?' => {
                    pi += 1;
                    si += 1;
                    continue;
                }
                '\\' if pi + 1 < p.len() && p[pi + 1] == s[si] => {
                    pi += 2;
                    si += 1;
                    continue;
                }
                c if c != '\\' && c == s[si] => {
                    pi += 1;
                    si += 1;
                    continue;
                }
                _ => {}
            }
        }
        match star {
            Some((sp, ss)) => {
                pi = sp + 1;
                si = ss + 1;
                star = Some((sp, ss + 1));
            }
            None => return false,
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

pub fn content_type_for(path: &str) -> &'static str {
    let ext = Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "js" | "mjs" | "cjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "html" | "htm" => "text/html; charset=utf-8",
        "json" | "map" => "application/json; charset=utf-8",
        "wasm" => "application/wasm",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "ico" => "image/x-icon",
        "txt" => "text/plain; charset=utf-8",
        "xml" => "application/xml",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "ogg" => "audio/ogg",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "glb" => "model/gltf-binary",
        "gltf" => "model/gltf+json",
        _ => "application/octet-stream",
    }
}

fn fetch_response(rules: &[LoadedOverride], event: &Value) -> (&'static str, Value) {
    let params = &event["params"];
    let request_id = params["requestId"].as_str().unwrap_or_default().to_string();
    let url = params["request"]["url"].as_str().unwrap_or_default();
    let hit = rules.iter().find(|o| {
        o.regex.as_ref().map_or_else(
            || url_pattern_matches(&o.pattern, url),
            |re| re.is_match(url),
        )
    });
    match hit {
        Some(o) => (
            "Fetch.fulfillRequest",
            json!({
                "requestId": request_id,
                "responseCode": o.status,
                "responseHeaders": o.response_headers(),
                "body": o.body_b64,
            }),
        ),
        None => ("Fetch.continueRequest", json!({ "requestId": request_id })),
    }
}

impl CdpClient {
    /// Apply (or update, or remove) Fetch interception for this page before navigation.
    pub async fn set_url_overrides(&mut self, overrides: Vec<LoadedOverride>) -> Result<()> {
        let patterns: Vec<String> = overrides.iter().map(|o| o.pattern.clone()).collect();
        self.url_overrides = overrides;
        if patterns.is_empty() {
            if self.fetch_enabled {
                self.flush_fetch_pending().await?;
                self.call("Fetch.disable", json!({})).await?;
                self.fetch_enabled = false;
                self.applied_override_patterns.clear();
            }
            return Ok(());
        }
        if !self.fetch_enabled || self.applied_override_patterns != patterns {
            // CDP understands globs only. A single catch-all lets local rules
            // handle richer patterns without installing overlapping filters.
            let catch_all = patterns.iter().any(|p| {
                ["regex:", "prefix:", "contains:"].iter().any(|k| p.starts_with(k))
            });
            let list: Vec<Value> = if catch_all {
                vec![json!({"urlPattern":"*", "requestStage":"Request"})]
            } else {
                patterns.iter().map(|p| json!({"urlPattern":p,"requestStage":"Request"})).collect()
            };
            self.call("Fetch.enable", json!({ "patterns": list }))
                .await?;
            self.fetch_enabled = true;
            self.applied_override_patterns = patterns;
        }
        Ok(())
    }

    pub fn url_overrides_active(&self) -> bool {
        self.fetch_enabled
    }

    /// Answer queued `Fetch.requestPaused` events. Replies are fire-and-forget;
    /// their responses carry ids no caller waits on, so loops ignore them.
    pub(super) async fn flush_fetch_pending(&mut self) -> Result<()> {
        while let Some(event) = self.fetch_pending.front() {
            let (method, body) = fetch_response(&self.url_overrides, event);
            let id = self.next_id;
            self.next_id += 1;
            let mut payload = json!({"id": id, "method": method, "params": body});
            if let Some(sid) = event
                .get("sessionId")
                .and_then(Value::as_str)
                .or(self.session_id.as_deref())
            {
                payload["sessionId"] = json!(sid);
            }
            if method == "Fetch.fulfillRequest" {
                self.override_hits += 1;
            }
            self.ws
                .send(Message::Text(payload.to_string().into()))
                .await
                .map_err(|e| OsMiniError::Other(format!("CDP send failed: {e}")))?;
            self.fetch_pending.pop_front();
        }
        Ok(())
    }

    pub fn take_override_hits(&mut self) -> u64 {
        std::mem::take(&mut self.override_hits)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_array_map_alias_and_cli_specs() {
        let arr = parse_overrides(&json!({
            "override_urls": [{"pattern": "*://example.com/app.js", "path": "local/app.js"}]
        }))
        .unwrap();
        assert_eq!(
            arr,
            [rule("*://example.com/app.js", "local/app.js").unwrap()]
        );
        let map = parse_overrides(&json!({"route": {"*://example.com/app.js": "local/app.js"}}))
            .unwrap();
        assert_eq!(map, arr);
        let both = parse_overrides(&json!({
            "override_urls": ["*/a.js=a.js", "*/q?x=1=mounts/site/q.js"],
            "route": {"*/a.js": "b.js"}
        }))
        .unwrap();
        assert_eq!(both.len(), 2);
        assert_eq!(both[0].path, "mounts/site/q.js");
        assert_eq!(both[0].pattern, "*/q?x=1");
        assert_eq!(both[1].path, "b.js", "route replaces the same pattern");
        assert!(parse_overrides(&json!({})).unwrap().is_empty());
        for bad in [
            json!({"override_urls": [{"pattern": "*"}]}),
            json!({"override_urls": [{"pattern": "", "path": "x"}]}),
            json!({"route": {"*": 3}}),
            json!({"route": 7}),
            json!({"route": ["no-equals"]}),
        ] {
            assert!(parse_overrides(&bad).is_err(), "{bad}");
        }
        assert!(parse_override_spec("pattern").is_err());
    }

    #[test]
    fn url_patterns_match_like_cdp() {
        assert!(url_pattern_matches("*://example.com/app.js", "https://example.com/app.js"));
        assert!(!url_pattern_matches("*://example.com/app.js", "https://example.com/app.js?v=2"));
        assert!(url_pattern_matches("*://example.com/app.js*", "https://example.com/app.js?v=2"));
        assert!(url_pattern_matches("https://?.test/*", "https://a.test/x/y"));
        assert!(!url_pattern_matches("https://?.test/*", "https://ab.test/x"));
        assert!(url_pattern_matches(r"*/a\*b", "x/a*b"));
        assert!(!url_pattern_matches(r"*/a\*b", "x/axxb"));
        assert!(url_pattern_matches("*", ""));
    }

    #[test]
    fn inline_headers_and_patterns() {
        let rules=parse_overrides(&json!({"overrides":[{"pattern":"regex:chunk[0-9]+","body":"hi","status":202,"headers":{"Cache-Control":"private"}}]})).unwrap();
        let loaded = LoadedOverride::new(&rules[0], b"hi").unwrap();
        assert_eq!(loaded.status, 202);
        let event = |url: &str| json!({"params":{"requestId":"r","request":{"url":url}}});
        let rules = [loaded];
        let (method, params) = fetch_response(&rules, &event("https://example.test/chunk22"));
        assert_eq!(method, "Fetch.fulfillRequest");
        assert_eq!(params["responseCode"], 202);
        assert_eq!(params["body"], "aGk=");
        assert_eq!(params["responseHeaders"][0]["value"], "private");
        assert_eq!(
            fetch_response(&rules, &event("https://example.test/other")),
            ("Fetch.continueRequest", json!({"requestId":"r"}))
        );
        assert!(url_pattern_matches("contains:chunk", "/chunk.js"));
        assert!(!url_pattern_matches("prefix:chunk", "/chunk.js"));
        for route in [
            json!({"pattern":"*","body":"","path":"a"}),
            json!({"pattern":"*","body":"","status":600}),
            json!({"pattern":"*","body":"","headers":{"x":"bad\nvalue"}}),
        ] {
            assert!(parse_overrides(&json!({"routes":[route]})).is_err());
        }
    }

    #[test]
    fn content_types_follow_extension() {
        assert!(content_type_for("local/app.js").starts_with("text/javascript"));
        assert!(content_type_for("x/STYLE.CSS").starts_with("text/css"));
        assert_eq!(content_type_for("a.wasm"), "application/wasm");
        assert_eq!(content_type_for("noext"), "application/octet-stream");
        let loaded = LoadedOverride::new(&rule("*", "a.html").unwrap(), b"hi").unwrap();
        assert_eq!(loaded.body_b64, "aGk=");
        assert!(loaded.content_type.starts_with("text/html"));
    }
}
