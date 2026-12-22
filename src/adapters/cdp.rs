use crate::adapters::browser::{file_url, BrowserLaunchOpts};
use crate::error::{OsMiniError, Result};
use crate::vfs::Vfs;
use base64::Engine;
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::time::{sleep, Instant};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{connect_async, MaybeTlsStream, WebSocketStream};

type WsStream = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BrowserStep {
    pub action: String,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub html_path: Option<String>,
    #[serde(default)]
    pub ms: Option<u64>,
    #[serde(default)]
    pub selector: Option<String>,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub expression: Option<String>,
    #[serde(default)]
    pub output: Option<String>,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StepResult {
    pub action: String,
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
}

pub fn parse_steps(args: &Value) -> Result<Vec<BrowserStep>> {
    let raw = args
        .get("steps")
        .cloned()
        .ok_or_else(|| OsMiniError::Invalid("interactive browser requires steps".into()))?;
    let steps: Vec<BrowserStep> = if let Some(text) = raw.as_str() {
        serde_json::from_str(text)?
    } else {
        serde_json::from_value(raw)?
    };
    if steps.is_empty() {
        return Err(OsMiniError::Invalid(
            "interactive browser steps cannot be empty".into(),
        ));
    }
    for step in &steps {
        validate_step(step)?;
    }
    Ok(steps)
}

fn validate_step(step: &BrowserStep) -> Result<()> {
    match step.action.as_str() {
        "navigate" => {
            if step.url.is_none() && step.html_path.is_none() {
                return Err(OsMiniError::Invalid(
                    "navigate requires url or html_path".into(),
                ));
            }
        }
        "wait_ms" => {
            if step.ms.is_none() {
                return Err(OsMiniError::Invalid("wait_ms requires ms".into()));
            }
        }
        "wait_for_selector" | "click" => {
            if step.selector.as_deref().unwrap_or("").is_empty() {
                return Err(OsMiniError::Invalid(format!(
                    "{} requires selector",
                    step.action
                )));
            }
        }
        "type" => {
            if step.selector.as_deref().unwrap_or("").is_empty() || step.text.is_none() {
                return Err(OsMiniError::Invalid(
                    "type requires selector and text".into(),
                ));
            }
        }
        "eval_js" => {
            if step.expression.as_deref().unwrap_or("").is_empty() {
                return Err(OsMiniError::Invalid("eval_js requires expression".into()));
            }
        }
        "screenshot" | "dump_dom" => {}
        other => {
            return Err(OsMiniError::Invalid(format!(
                "unsupported browser step '{other}'"
            )));
        }
    }
    Ok(())
}

pub async fn wait_for_debug_port(user_data_dir: &Path, timeout_ms: u64) -> Result<u16> {
    let path = user_data_dir.join("DevToolsActivePort");
    let deadline = Instant::now() + Duration::from_millis(timeout_ms.max(1));
    loop {
        if path.exists() {
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            if let Some(line) = text.lines().next() {
                if let Ok(port) = line.trim().parse::<u16>() {
                    if port > 0 {
                        return Ok(port);
                    }
                }
            }
        }
        if Instant::now() >= deadline {
            return Err(OsMiniError::Timeout(timeout_ms));
        }
        sleep(Duration::from_millis(40)).await;
    }
}

pub async fn discover_page_ws(port: u16) -> Result<String> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
        .map_err(|e| OsMiniError::Other(e.to_string()))?;
    let version_url = format!("http://127.0.0.1:{port}/json/version");
    let version: Value = client
        .get(&version_url)
        .send()
        .await
        .map_err(|e| OsMiniError::Other(format!("CDP version probe failed: {e}")))?
        .json()
        .await
        .map_err(|e| OsMiniError::Other(format!("CDP version JSON failed: {e}")))?;
    if let Some(url) = version.get("webSocketDebuggerUrl").and_then(|v| v.as_str()) {
        if url.starts_with("ws://127.0.0.1") || url.starts_with("ws://localhost") {
            // Prefer a page target when one is listed.
            if let Ok(list) = client
                .get(format!("http://127.0.0.1:{port}/json/list"))
                .send()
                .await
            {
                if let Ok(targets) = list.json::<Vec<Value>>().await {
                    for target in targets {
                        let kind = target.get("type").and_then(|v| v.as_str()).unwrap_or("");
                        if kind == "page" {
                            if let Some(ws) =
                                target.get("webSocketDebuggerUrl").and_then(|v| v.as_str())
                            {
                                if ws.starts_with("ws://127.0.0.1") || ws.starts_with("ws://localhost")
                                {
                                    return Ok(ws.to_string());
                                }
                            }
                        }
                    }
                }
            }
            return Ok(url.to_string());
        }
    }
    Err(OsMiniError::Other(
        "Chrome DevTools did not advertise a local websocket".into(),
    ))
}

pub struct CdpClient {
    ws: WsStream,
    next_id: u64,
}

impl CdpClient {
    pub async fn connect(ws_url: &str) -> Result<Self> {
        let (ws, _) = connect_async(ws_url)
            .await
            .map_err(|e| OsMiniError::Other(format!("CDP websocket connect failed: {e}")))?;
        Ok(Self { ws, next_id: 1 })
    }

    pub async fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        let id = self.next_id;
        self.next_id += 1;
        let payload = json!({"id": id, "method": method, "params": params});
        self.ws
            .send(Message::Text(payload.to_string().into()))
            .await
            .map_err(|e| OsMiniError::Other(format!("CDP send failed: {e}")))?;
        loop {
            let msg = self
                .ws
                .next()
                .await
                .ok_or_else(|| OsMiniError::Other("CDP websocket closed".into()))?
                .map_err(|e| OsMiniError::Other(format!("CDP websocket error: {e}")))?;
            let text = match msg {
                Message::Text(text) => text.to_string(),
                Message::Binary(bin) => String::from_utf8_lossy(&bin).into_owned(),
                Message::Ping(_) | Message::Pong(_) | Message::Frame(_) => continue,
                Message::Close(_) => {
                    return Err(OsMiniError::Other("CDP websocket closed".into()));
                }
            };
            let value: Value = serde_json::from_str(&text)?;
            if value.get("id").and_then(|v| v.as_u64()) == Some(id) {
                if let Some(err) = value.get("error") {
                    return Err(OsMiniError::Other(format!("CDP {method} failed: {err}")));
                }
                return Ok(value.get("result").cloned().unwrap_or(Value::Null));
            }
        }
    }

    pub async fn evaluate(&mut self, expression: &str) -> Result<Value> {
        let result = self
            .call(
                "Runtime.evaluate",
                json!({
                    "expression": expression,
                    "returnByValue": true,
                    "awaitPromise": true
                }),
            )
            .await?;
        if let Some(exc) = result.get("exceptionDetails") {
            return Err(OsMiniError::Other(format!("JavaScript error: {exc}")));
        }
        Ok(result
            .get("result")
            .and_then(|r| r.get("value"))
            .cloned()
            .unwrap_or(Value::Null))
    }
}

pub struct InteractContext<'a> {
    pub vfs: &'a Vfs,
    pub resolve_html: &'a (dyn Fn(&str) -> Result<PathBuf> + Send + Sync),
}

pub async fn run_steps(
    client: &mut CdpClient,
    ctx: &InteractContext<'_>,
    steps: &[BrowserStep],
    default_wait_ms: u64,
) -> Result<(Vec<StepResult>, Vec<String>, String)> {
    client.call("Page.enable", json!({})).await?;
    client.call("Runtime.enable", json!({})).await?;
    let mut results = Vec::new();
    let mut outputs = Vec::new();
    let mut last_dom = String::new();

    for step in steps {
        match step.action.as_str() {
            "navigate" => {
                let target = resolve_navigate_target(ctx, step)?;
                client
                    .call("Page.navigate", json!({"url": target}))
                    .await?;
                let wait = step.ms.unwrap_or(default_wait_ms);
                if wait > 0 {
                    sleep(Duration::from_millis(wait)).await;
                }
                results.push(StepResult {
                    action: step.action.clone(),
                    ok: true,
                    value: Some(json!({"url": target})),
                    output: None,
                });
            }
            "wait_ms" => {
                let ms = step.ms.unwrap_or(0).min(crate::adapters::browser::MAX_WAIT_MS);
                sleep(Duration::from_millis(ms)).await;
                results.push(ok_step(step, None, None));
            }
            "wait_for_selector" => {
                let selector = step.selector.clone().unwrap_or_default();
                let timeout = step.timeout_ms.unwrap_or(5_000);
                wait_for_selector(client, &selector, timeout).await?;
                results.push(ok_step(step, Some(json!({"selector": selector})), None));
            }
            "click" => {
                let selector = step.selector.clone().unwrap_or_default();
                let expr = format!(
                    "(() => {{ const el = document.querySelector({}); if (!el) throw new Error('selector not found'); el.click(); return true; }})()",
                    serde_json::to_string(&selector)?
                );
                client.evaluate(&expr).await?;
                results.push(ok_step(step, Some(json!({"selector": selector})), None));
            }
            "type" => {
                let selector = step.selector.clone().unwrap_or_default();
                let text = step.text.clone().unwrap_or_default();
                let expr = format!(
                    "(() => {{ const el = document.querySelector({}); if (!el) throw new Error('selector not found'); el.focus(); el.value = {}; el.dispatchEvent(new Event('input', {{ bubbles: true }})); el.dispatchEvent(new Event('change', {{ bubbles: true }})); return el.value; }})()",
                    serde_json::to_string(&selector)?,
                    serde_json::to_string(&text)?
                );
                let value = client.evaluate(&expr).await?;
                results.push(ok_step(step, Some(value), None));
            }
            "eval_js" => {
                let expression = step.expression.clone().unwrap_or_default();
                let value = client.evaluate(&expression).await?;
                results.push(ok_step(step, Some(value), None));
            }
            "screenshot" => {
                let output = step
                    .output
                    .clone()
                    .unwrap_or_else(|| "screenshot.png".into());
                let shot = client
                    .call("Page.captureScreenshot", json!({"format": "png"}))
                    .await?;
                let data = shot
                    .get("data")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| OsMiniError::Other("screenshot missing data".into()))?;
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(data)
                    .map_err(|e| OsMiniError::Invalid(format!("screenshot decode failed: {e}")))?;
                ctx.vfs.write(&output, &bytes)?;
                outputs.push(output.clone());
                results.push(ok_step(step, None, Some(output)));
            }
            "dump_dom" => {
                let html = client
                    .evaluate("document.documentElement ? document.documentElement.outerHTML : ''")
                    .await?;
                last_dom = html.as_str().unwrap_or("").to_string();
                let mut output_name = None;
                if let Some(output) = &step.output {
                    ctx.vfs.write(output, last_dom.as_bytes())?;
                    outputs.push(output.clone());
                    output_name = Some(output.clone());
                }
                results.push(ok_step(step, Some(json!(last_dom)), output_name));
            }
            _ => unreachable!(),
        }
    }
    Ok((results, outputs, last_dom))
}

fn ok_step(step: &BrowserStep, value: Option<Value>, output: Option<String>) -> StepResult {
    StepResult {
        action: step.action.clone(),
        ok: true,
        value,
        output,
    }
}

fn resolve_navigate_target(ctx: &InteractContext<'_>, step: &BrowserStep) -> Result<String> {
    if let Some(url) = &step.url {
        if url.starts_with("http://")
            || url.starts_with("https://")
            || url.starts_with("file:")
            || url == "about:blank"
        {
            return Ok(url.clone());
        }
        return Err(OsMiniError::Invalid(
            "url must be http(s), file://, or about:blank".into(),
        ));
    }
    if let Some(path) = &step.html_path {
        let resolved = (ctx.resolve_html)(path)?;
        return Ok(file_url(&resolved));
    }
    Err(OsMiniError::Invalid(
        "navigate requires url or html_path".into(),
    ))
}

async fn wait_for_selector(client: &mut CdpClient, selector: &str, timeout_ms: u64) -> Result<()> {
    let deadline = Instant::now() + Duration::from_millis(timeout_ms.max(1));
    let expr = format!(
        "!!document.querySelector({})",
        serde_json::to_string(selector)?
    );
    loop {
        let found = client.evaluate(&expr).await?;
        if found.as_bool() == Some(true) {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(OsMiniError::Timeout(timeout_ms));
        }
        sleep(Duration::from_millis(50)).await;
    }
}

pub fn launch_opts_from_args(args: &Value) -> Result<BrowserLaunchOpts> {
    let gpu = args.get("gpu").and_then(|v| v.as_bool()).unwrap_or(false);
    let wait_ms = args.get("wait_ms").and_then(|v| v.as_u64());
    BrowserLaunchOpts::new(gpu, wait_ms)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_and_validates_steps() {
        let steps = parse_steps(&json!({
            "steps": [
                {"action":"navigate","url":"https://example.com"},
                {"action":"wait_ms","ms":10},
                {"action":"wait_for_selector","selector":"#app"},
                {"action":"click","selector":"button"},
                {"action":"type","selector":"input","text":"hi"},
                {"action":"eval_js","expression":"1+1"},
                {"action":"screenshot","output":"shot.png"},
                {"action":"dump_dom","output":"dom.html"}
            ]
        }))
        .unwrap();
        assert_eq!(steps.len(), 8);
        assert!(parse_steps(&json!({"steps":[{"action":"explode"}]})).is_err());
        assert!(parse_steps(&json!({"steps":[{"action":"click"}]})).is_err());
    }

    #[tokio::test]
    async fn cdp_client_round_trip_against_mock() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            while let Some(Ok(msg)) = ws.next().await {
                if let Message::Text(text) = msg {
                    let req: Value = serde_json::from_str(&text).unwrap();
                    let id = req.get("id").cloned().unwrap_or(json!(1));
                    let method = req.get("method").and_then(|v| v.as_str()).unwrap_or("");
                    let result = if method == "Runtime.evaluate" {
                        json!({"result": {"type":"number","value": 2}})
                    } else {
                        json!({})
                    };
                    let reply = json!({"id": id, "result": result});
                    ws.send(Message::Text(reply.to_string().into()))
                        .await
                        .unwrap();
                }
            }
        });
        let mut client = CdpClient::connect(&format!("ws://{addr}")).await.unwrap();
        client.call("Page.enable", json!({})).await.unwrap();
        let value = client.evaluate("1+1").await.unwrap();
        assert_eq!(value, json!(2));
    }
}
