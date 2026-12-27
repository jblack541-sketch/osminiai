use super::*;
use std::collections::HashMap;

const LIMIT: usize = 2000;

#[derive(Default)]
pub(super) struct Capture {
    console: VecDeque<Value>,
    errors: VecDeque<Value>,
    console_cut: bool,
    requests: VecDeque<(String, Value)>,
    pending: HashMap<String, Value>,
    network_cut: bool,
    pub network_enabled: bool,
    pub console_enabled: bool,
}

fn argument(arg: &Value) -> String {
    let v = arg
        .get("value")
        .or_else(|| arg.get("description"))
        .unwrap_or(arg);
    v.as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| v.to_string())
}

impl Capture {
    pub fn event(&mut self, method: &str, p: &Value) {
        match method {
            "Runtime.consoleAPICalled" if self.console_enabled => {
                let text = p["args"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(argument)
                    .collect::<Vec<_>>()
                    .join(" ");
                let mut row = json!({"level":p["type"],"text":text,"source":"console-api","timestamp":p["timestamp"]});
                let frame = &p["stackTrace"]["callFrames"][0];
                if !frame["url"].is_null() {
                    row["url"] = frame["url"].clone();
                }
                if !frame["lineNumber"].is_null() {
                    row["line"] = frame["lineNumber"].clone();
                }
                self.console.push_back(row);
            }
            "Runtime.exceptionThrown" if self.console_enabled => {
                let d = &p["exceptionDetails"];
                let text = d.pointer("/exception/description").unwrap_or(&d["text"]);
                self.errors.push_back(json!({"text":text,"timestamp":p["timestamp"],"url":d["url"],"line":d["lineNumber"],"column":d["columnNumber"]}));
            }
            "Network.requestWillBeSent"
            | "Network.responseReceived"
            | "Network.loadingFailed"
            | "Network.loadingFinished"
                if self.network_enabled =>
            {
                self.network(method, p)
            }
            _ => return,
        }
        for queue in [&mut self.console, &mut self.errors] {
            if queue.len() > LIMIT {
                queue.pop_front();
                self.console_cut = true;
            }
        }
    }

    fn network(&mut self, method: &str, p: &Value) {
        let id = p["requestId"].as_str().unwrap_or_default();
        if method == "Network.loadingFinished" {
            self.pending.remove(id);
            return;
        }
        let mut row = self.pending.remove(id).unwrap_or_else(
            || json!({"url":null,"method":null,"type":null,"status":null,"error":null}),
        );
        if method == "Network.requestWillBeSent" {
            if let Some(redir) = p.get("redirectResponse") {
                row["status"] = redir["status"].clone();
                row["url"] = redir["url"].clone();
                self.update(id, row);
            }
            row = json!({"url":p["request"]["url"],"method":p["request"]["method"],"type":p["type"],"status":null,"error":null});
            self.requests.push_back((id.into(), row.clone()));
        } else {
            if !p["type"].is_null() {
                row["type"] = p["type"].clone();
            }
            if method == "Network.loadingFailed" {
                row["error"] = p["errorText"].clone();
            } else {
                row["status"] = p["response"]["status"].clone();
                row["url"] = p["response"]["url"].clone();
            }
            self.update(id, row.clone());
        }
        if method != "Network.loadingFailed" {
            if self.pending.len() >= LIMIT {
                if let Some(old) = self.pending.keys().next().cloned() {
                    self.pending.remove(&old);
                }
                self.network_cut = true;
            }
            self.pending.insert(id.into(), row);
        }
        while self.requests.len() > LIMIT {
            self.requests.pop_front();
            self.network_cut = true;
        }
    }

    fn update(&mut self, id: &str, row: Value) {
        if let Some(entry) = self.requests.iter_mut().rev().find(|r| r.0 == id) {
            entry.1 = row;
        } else {
            self.requests.push_back((id.into(), row));
        }
    }

    pub fn take(&mut self, opts: &InteractOptions) -> Value {
        let mut out = json!({});
        if opts.console_log {
            out["console"] = Value::Array(self.console.drain(..).collect());
            out["page_errors"] = Value::Array(self.errors.drain(..).collect());
            if std::mem::take(&mut self.console_cut) {
                out["console_truncated"] = json!(true);
            }
        }
        if opts.network_log {
            let rows: Vec<_> = self.requests.drain(..).map(|r| r.1).collect();
            let failed: Vec<_> = rows
                .iter()
                .filter(|r| {
                    !r["error"].is_null() || r["status"].as_f64().unwrap_or_default() >= 400.
                })
                .collect();
            out["network"] = json!({"failed":failed});
            if opts.network_all {
                out["network"]["requests"] = Value::Array(rows);
            }
            if std::mem::take(&mut self.network_cut) {
                out["network_truncated"] = json!(true);
            }
        }
        out
    }
}

#[test]
fn live_buffers_drain_independently() {
    let mut logs = Capture {
        network_enabled: true,
        console_enabled: true,
        ..Default::default()
    };
    logs.event("Runtime.consoleAPICalled",&json!({"type":"log","args":[{"value":"count"},{"value":3}],"timestamp":1,"stackTrace":{"callFrames":[{"url":"app.js","lineNumber":5}]}}));
    logs.event(
        "Runtime.exceptionThrown",
        &json!({"timestamp":2,"exceptionDetails":{"text":"boom"}}),
    );
    logs.event("Network.requestWillBeSent",&json!({"requestId":"a","type":"Fetch","request":{"url":"https://example.com","method":"GET"}}));
    logs.event(
        "Network.responseReceived",
        &json!({"requestId":"a","response":{"url":"https://example.com","status":404}}),
    );
    logs.event(
        "Network.loadingFailed",
        &json!({"requestId":"b","type":"Script","errorText":"offline"}),
    );
    let console = InteractOptions::from_args(&json!({"console_log":true}), 100).unwrap();
    let first = logs.take(&console);
    assert_eq!(first["console"][0]["text"], "count 3");
    assert_eq!(first["console"][0]["line"], 5);
    assert_eq!(first["page_errors"][0]["text"], "boom");
    assert!(first.get("network").is_none());
    assert_eq!(logs.take(&console), json!({"console":[],"page_errors":[]}));
    let network = InteractOptions::from_args(&json!({"network_log":"all"}), 100).unwrap();
    let second = logs.take(&network);
    assert_eq!(second["network"]["failed"][0]["method"], "GET");
    assert_eq!(second["network"]["requests"][1]["error"], "offline");
    assert_eq!(
        logs.take(&network)["network"],
        json!({"failed":[],"requests":[]})
    );
}
