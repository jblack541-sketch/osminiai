use crate::config::Capabilities;
use crate::error::OsMiniError;
use crate::http_tool::HttpRequest;
use crate::kernel::Kernel;
use serde_json::{json, Value};
use std::collections::HashMap;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

const PROTOCOL_VERSION: &str = "2024-11-05";

#[derive(Clone)]
pub struct McpServer {
    kernel: Kernel,
    companion: Option<crate::companion::CompanionHub>,
}

impl McpServer {
    pub fn new(kernel: Kernel) -> Self {
        Self { kernel, companion: None }
    }

    pub(crate) fn with_companion(mut self, hub: crate::companion::CompanionHub) -> Self {
        self.companion = Some(hub);
        self
    }

    pub async fn serve_stdio(&self) -> crate::error::Result<()> {
        let result = tokio::select! {
            result = self.read_stdio() => result,
            _ = tokio::signal::ctrl_c() => Ok(()),
        };
        self.kernel.processes().stop_all();
        crate::desktop_control::shutdown();
        result
    }

    async fn read_stdio(&self) -> crate::error::Result<()> {
        let stdin = BufReader::new(tokio::io::stdin());
        let mut lines = stdin.lines();
        let mut stdout = tokio::io::stdout();
        while let Some(line) = lines.next_line().await? {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            if let Some(response) = self.handle_line(line).await {
                stdout.write_all(response.as_bytes()).await?;
                stdout.write_all(b"\n").await?;
                stdout.flush().await?;
            }
        }
        Ok(())
    }

    pub async fn handle_line(&self, line: &str) -> Option<String> {
        let value: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(err) => {
                return Some(
                    json!({
                        "jsonrpc": "2.0",
                        "id": null,
                        "error": {"code": -32700, "message": format!("parse error: {err}")}
                    })
                    .to_string(),
                )
            }
        };
        self.handle_value(value).await.map(|v| v.to_string())
    }

    pub async fn handle_value(&self, value: Value) -> Option<Value> {
        value.get("method")?;
        let method = value.get("method").and_then(|m| m.as_str()).unwrap_or("");
        let id = value.get("id").cloned();
        let params = value.get("params").cloned().unwrap_or(json!({}));
        let is_notification = id.is_none();

        let result = match method {
            "initialize" => Ok(json!({
                "protocolVersion": params.get("protocolVersion").and_then(|v| v.as_str()).unwrap_or(PROTOCOL_VERSION),
                "capabilities": {
                    "tools": {"listChanged": false},
                    "resources": {"subscribe": false, "listChanged": false},
                    "prompts": {"listChanged": false}
                },
                "serverInfo": { "name": "osminiai", "version": env!("CARGO_PKG_VERSION") },
                "instructions": "Use OSminiAI's built-in tools whenever they can do the job instead of separate tools; if OSminiAI cannot do a job, use another tool and say why. Linux ARM64 includes the bundled OSminiBrowser and VROOOM. Blender has no official Linux ARM64 build, so run heavy Blender renders on the person's own PC with Blender installed. OSminiAI micro-kernel: VFS, snapshots, Wasm/native execution, HTTP, tasks, shared memory, headless host adapters, reusable multi-step skills, compact page maps, visual checks, session recording, optional approvals, and optional local AI. Start with kernel_info and vfs_list. Read https://osminiai.org/agents.md for when and how to use each capability."
            })),
            "notifications/initialized" | "initialized" => {
                return None;
            }
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({ "tools": tool_catalog() })),
            "tools/call" => self.call_tool(params).await,
            "resources/list" | "resources/read" | "prompts/list" | "prompts/get" =>
                crate::mcp_catalog::dispatch(&self.kernel, method, &params),
            other => Err(rpc_error(-32601, format!("method not found: {other}"))),
        };

        if is_notification {
            return None;
        }
        let id = id.unwrap_or(Value::Null);
        Some(match result {
            Ok(result) => json!({"jsonrpc":"2.0","id": id, "result": result}),
            Err(err) => json!({"jsonrpc":"2.0","id": id, "error": err}),
        })
    }

    async fn call_tool(&self, params: Value) -> std::result::Result<Value, Value> {
        let name = params
            .get("name")
            .and_then(|v| v.as_str())
            .ok_or_else(|| rpc_error(-32602, "missing tool name".into()))?;
        let args = params.get("arguments").cloned().unwrap_or(json!({}));
        // Keep desktop calls outside invoke, which also serves automated tasks.
        if name.starts_with("desktop_") {
            let home = self.kernel.config().home.clone();
            let tool = name.to_owned();
            let result = tokio::task::spawn_blocking(move || crate::desktop_control::call(&home, &tool, args))
                .await.unwrap_or_else(|_| Err(OsMiniError::msg("desktop worker failed")));
            if name == "desktop_screenshot" {
                if let Ok(content) = &result {
                    crate::watch::note_desktop_frame(content);
                }
            }
            return Ok(match result {
                Ok(content) => json!({"content":[content],"isError":false}),
                Err(e) => json!({"content":[{"type":"text","text":e.to_string()}],"isError":true}),
            });
        }
        match self.invoke(name, args).await {
            Ok(value) => Ok(json!({
                "content": [{"type":"text","text": pretty(&crate::secrets::scrub(&self.kernel.config().home,value))}],
                "isError": false
            })),
            Err(err) => Ok(json!({
                "content": [{"type":"text","text": crate::secrets::scrub(&self.kernel.config().home,json!(err.to_string()))}],
                "isError": true
            })),
        }
    }

    pub(crate) async fn invoke(&self, name: &str, args: Value) -> crate::error::Result<Value> {
        let session = arg_str(&args, "session").unwrap_or_else(|| "default".into());
        match name {
            "team_context" => crate::companion::team::context::read(
                self.kernel.config().home.clone(), arg_str(&args, "since"), arg_str(&args, "search"),
            ).await,
            "companion_say" => {
                if let Some(hub) = &self.companion {
                    return hub.report(&self.kernel, args).map_err(OsMiniError::Invalid);
                }
                crate::companion::discovery::request(
                    None, self.kernel.config().home.clone(), reqwest::Method::POST, args,
                ).await
            }
            "session_create" => {
                let name = arg_str(&args, "name").unwrap_or_else(|| "agent".into());
                let caps = parse_caps(&args);
                Ok(serde_json::to_value(self.kernel.create_session(
                    arg_str(&args, "id").as_deref(),
                    &name,
                    caps,
                )?)?)
            }
            "session_list" => Ok(serde_json::to_value(self.kernel.list_sessions())?),
            "lock_acquire" | "lock_release" | "lock_list" =>
                crate::locks::invoke(&self.kernel, &session, name, &args),
            "vfs_read" => {
                let path = require(&args, "path")?;
                let bytes = self.kernel.vfs_read(&session, &path)?;
                Ok(json!({"path": path, "content": String::from_utf8_lossy(&bytes)}))
            }
            "vfs_write" => {
                let path = require(&args, "path")?;
                let content = require(&args, "content")?;
                self.kernel.vfs_write_as(&session, &path, content.as_bytes(), args["owner"].as_str())?;
                Ok(json!({"ok": true, "path": path}))
            }
            "vfs_append" => {
                let path = require(&args, "path")?;
                let content = require(&args, "content")?;
                self.kernel
                    .vfs_append_as(&session, &path, content.as_bytes(), args["owner"].as_str())?;
                Ok(json!({"ok": true, "path": path}))
            }
            "vfs_delete" => {
                let path = require(&args, "path")?;
                self.kernel.vfs_delete_as(&session, &path, args["owner"].as_str())?;
                Ok(json!({"ok": true}))
            }
            "vfs_list" => {
                let path = arg_str(&args, "path").unwrap_or_else(|| ".".into());
                Ok(serde_json::to_value(
                    self.kernel.vfs_list(&session, &path)?,
                )?)
            }
            "vfs_glob" => {
                let pattern = require(&args, "pattern")?;
                Ok(serde_json::to_value(
                    self.kernel.vfs_glob(&session, &pattern)?,
                )?)
            }
            "vfs_search" => {
                let pattern = arg_str(&args, "pattern").unwrap_or_else(|| "**".into());
                let query = arg_str(&args, "query");
                Ok(serde_json::to_value(self.kernel.vfs_search(
                    &session,
                    &pattern,
                    query.as_deref(),
                )?)?)
            }
            "vfs_stat" => {
                let path = require(&args, "path")?;
                Ok(serde_json::to_value(
                    self.kernel.vfs_stat(&session, &path)?,
                )?)
            }
            "vfs_diff" => {
                let left = require(&args, "left")?;
                let right = require(&args, "right")?;
                Ok(json!({"diff": self.kernel.vfs_diff(&session, &left, &right)?}))
            }
            "snapshot_create" => {
                let name = arg_str(&args, "name");
                Ok(serde_json::to_value(
                    self.kernel
                        .snapshot_create_named(&session, name.as_deref())
                        .await?,
                )?)
            }
            "snapshot_list" => Ok(serde_json::to_value(self.kernel.snapshot_list(&session)?)?),
            "snapshot_diff" => {
                let left = require(&args, "left")?;
                let right = arg_str(&args, "right").unwrap_or_else(|| "WORKSPACE".into());
                Ok(serde_json::to_value(
                    self.kernel.snapshot_diff(&session, &left, &right)?,
                )?)
            }
            "snapshot_rollback" => {
                let id = require(&args, "id")?;
                Ok(serde_json::to_value(
                    self.kernel.snapshot_rollback(&session, &id)?,
                )?)
            }
            "wasm_run" => {
                let wasm = load_wasm(&self.kernel, &session, &args)?;
                let func = arg_str(&args, "func");
                let func_args = args
                    .get("func_args")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|v| v.as_i64().map(|n| n as i32))
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                let wasm_args = string_array(&args, "args");
                let stdin = arg_str(&args, "stdin").unwrap_or_default();
                let fuel = args.get("fuel").and_then(|v| v.as_u64());
                let timeout_ms = args.get("timeout_ms").and_then(|v| v.as_u64());
                Ok(serde_json::to_value(self.kernel.wasm_run(
                    &session,
                    &wasm,
                    &wasm_args,
                    stdin.as_bytes(),
                    func.as_deref(),
                    &func_args,
                    fuel,
                    timeout_ms,
                )?)?)
            }
            "native_log" | "native_stop" | "native_list" => {
                if !self.kernel.session(&session)?.caps.allow_exec {
                    return Err(OsMiniError::Permission("allow_exec".into()));
                }
                self.kernel.processes().control(&self.kernel.config().home, &session, name, &arg_str(&args, "id").unwrap_or_default())
            }
            "native_start" | "native_run" => {
                let program = require(&args, "program")?;
                let cmd_args = string_array(&args, "args");
                let timeout_ms = args.get("timeout_ms").and_then(|v| v.as_u64());
                let stdin = arg_str(&args, "stdin");
                let cwd = arg_str(&args, "cwd");
                if name == "native_run" && stdin.is_none() && cwd.is_none() {
                    return Ok(serde_json::to_value(self.kernel.native_run(&session, &program, &cmd_args, timeout_ms).await?)?);
                }
                self.kernel.execute(&session, crate::processes::Request {
                    program: &program, args: &cmd_args, stdin, cwd, timeout: timeout_ms,
                    background: name == "native_start",
                }).await
            }
            "http_fetch" => {
                let req = HttpRequest {
                    method: arg_str(&args, "method").unwrap_or_else(|| "GET".into()),
                    url: require(&args, "url")?,
                    headers: header_map(&args),
                    body: arg_str(&args, "body"),
                    extract_text: args
                        .get("extract_text")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(true),
                };
                Ok(serde_json::to_value(
                    self.kernel.http_binary(&session, req, serde_json::from_value(args.clone())?).await?,
                )?)
            }
            "task_submit" => {
                let name = arg_str(&args, "name").unwrap_or_else(|| "task".into());
                let priority = args.get("priority").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
                let deps = string_array(&args, "deps");
                let payload = args
                    .get("payload")
                    .cloned()
                    .unwrap_or(json!({"kind":"echo"}));
                Ok(serde_json::to_value(
                    self.kernel
                        .task_submit(&session, &name, priority, deps, payload)?,
                )?)
            }
            "task_status" => {
                let id = require(&args, "id")?;
                Ok(serde_json::to_value(self.kernel.task_status(&id)?)?)
            }
            "task_list" => Ok(serde_json::to_value(
                self.kernel.task_list(arg_str(&args, "session").as_deref()),
            )?),
            "task_cancel" => {
                let id = require(&args, "id")?;
                Ok(serde_json::to_value(self.kernel.task_cancel(&id)?)?)
            }
            "task_wait" => {
                let id = require(&args, "id")?;
                let timeout_ms = args
                    .get("timeout_ms")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(5_000);
                Ok(serde_json::to_value(
                    self.kernel.wait_task(&id, timeout_ms).await?,
                )?)
            }
            "memory_set" => {
                let ns = arg_str(&args, "namespace").unwrap_or_else(|| "default".into());
                let key = require(&args, "key")?;
                let value = args.get("value").cloned().unwrap_or(Value::Null);
                let tags = string_array(&args, "tags");
                let ttl_ms = args.get("ttl_ms").and_then(|v| v.as_u64());
                Ok(serde_json::to_value(
                    self.kernel
                        .memory_set(&session, &ns, &key, value, tags, ttl_ms)?,
                )?)
            }
            "memory_get" => {
                let ns = arg_str(&args, "namespace").unwrap_or_else(|| "default".into());
                let key = require(&args, "key")?;
                Ok(serde_json::to_value(
                    self.kernel.memory_get(&session, &ns, &key)?,
                )?)
            }
            "memory_delete" => {
                let ns = arg_str(&args, "namespace").unwrap_or_else(|| "default".into());
                let key = require(&args, "key")?;
                Ok(json!({"deleted": self.kernel.memory_delete(&session, &ns, &key)?}))
            }
            "memory_search" => {
                let ns = arg_str(&args, "namespace");
                let query = arg_str(&args, "query");
                let tag = arg_str(&args, "tag");
                Ok(serde_json::to_value(self.kernel.memory_search(
                    &session,
                    ns.as_deref(),
                    query.as_deref(),
                    tag.as_deref(),
                )?)?)
            }
            "memory_publish" => {
                let topic = require(&args, "topic")?;
                let payload = args.get("payload").cloned().unwrap_or(Value::Null);
                Ok(serde_json::to_value(
                    self.kernel.publish(&session, &topic, payload)?,
                )?)
            }
            "kernel_info" => Ok(json!({
                "name": "osminiai",
                "version": env!("CARGO_PKG_VERSION"),
                "boot_ms": self.kernel.boot_ms(),
                "sessions": self.kernel.list_sessions(),
            })),
            "adapters_list" => Ok(serde_json::to_value(self.kernel.adapters_list())?),
            "mounts_list" => {
                let policy = crate::host::load(&self.kernel.config().home)?;
                let mut mounts = serde_json::to_value(self.kernel.mounts_list())?;
                for item in mounts.as_array_mut().unwrap() {
                    if let Some(project) = item["alias"].as_str().and_then(|a| policy.projects.get(a)) {
                        item["writable"] = json!(true);
                        item["ask"] = json!(project.ask);
                    }
                }
                Ok(mounts)
            }
            "skills_list" => Ok(serde_json::to_value(self.kernel.skills_list()?)?),
            "skills_get" => {
                let name = require(&args, "name")?;
                Ok(serde_json::to_value(self.kernel.skills_get(&name)?)?)
            }
            "skills_save" => {
                let skill = if let Some(raw) = args.get("skill") {
                    crate::skills::parse_skill_value(raw.clone())?
                } else if let Some(raw) = arg_str(&args, "json") {
                    crate::skills::parse_skill_json(&raw)?
                } else {
                    crate::skills::parse_skill_value(args.clone())?
                };
                Ok(serde_json::to_value(self.kernel.skills_save(skill)?)?)
            }
            "skills_run" => {
                let name = require(&args, "name")?;
                let vars = crate::skills::vars_from_json(
                    args.get("vars").unwrap_or(&json!({})),
                )?;
                let dry_run = args
                    .get("dry_run")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                Ok(serde_json::to_value(
                    self.kernel
                        .skills_run(&session, &name, vars, dry_run)
                        .await?,
                )?)
            }
            "skills_import" => {
                let overwrite = args
                    .get("overwrite")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let dry_run = args
                    .get("dry_run")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let payload = if let Some(raw) = arg_str(&args, "json") {
                    serde_json::from_str(&raw)?
                } else if let Some(bundle) = args.get("bundle").cloned() {
                    bundle
                } else if let Some(skill) = args.get("skill").cloned() {
                    skill
                } else if let Some(skills) = args.get("skills").cloned() {
                    json!({ "skills": skills })
                } else {
                    args.clone()
                };
                Ok(serde_json::to_value(self.kernel.skills_import_value(
                    payload, overwrite, dry_run,
                ))?)
            }
            "skills_export" => {
                let name = arg_str(&args, "name");
                self.kernel.skills_export(name.as_deref())
            }
            "tools_catalog" => Ok(json!({ "tools": self.kernel.tools_catalog() })),
            "tools_list" => Ok(serde_json::to_value(self.kernel.tools_list())?),
            "tools_install" => {
                let req = crate::tools::InstallRequest {
                    name: require(&args, "name")?,
                    url: arg_str(&args, "url"),
                    sha256: arg_str(&args, "sha256"),
                    bin: arg_str(&args, "bin"),
                    system: args.get("system").and_then(|v| v.as_bool()).unwrap_or(false),
                    dry_run: args
                        .get("dry_run")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false),
                    allow_http: args
                        .get("allow_http")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false),
                    cli_system_flag: false,
                };
                Ok(serde_json::to_value(self.kernel.tools_install(req).await?)?)
            }
            "tools_remove" => {
                let name = require(&args, "name")?;
                Ok(serde_json::to_value(self.kernel.tools_remove(&name)?)?)
            }
            "recorder_start" => Ok(serde_json::to_value(self.kernel.recorder().start())?),
            "recorder_stop" => Ok(serde_json::to_value(self.kernel.recorder().stop())?),
            "recorder_status" => Ok(serde_json::to_value(self.kernel.recorder().status())?),
            "recorder_save" | "recorder_export" => {
                let skill_name = require(&args, "name")?;
                let path = crate::recorder::SessionRecorder::agent_skill_path(
                    &self.kernel.config().home, &skill_name, arg_str(&args, "path").as_deref(),
                )?;
                let skill = self.kernel.recorder().export_to_path(
                    &skill_name,
                    &path,
                    arg_str(&args, "description").as_deref(),
                )?;
                let _ = self.kernel.skills_save(skill.clone());
                Ok(json!({"ok": true, "path": path, "skill": skill}))
            }
            "approvals_list" => Ok(json!({
                "config": self.kernel.approvals().config(),
                "pending": self.kernel.approvals().pending(),
                "items": self.kernel.approvals().list(),
            })),
            "approvals_decide" => {
                let id = require(&args, "id")?;
                if !self.kernel.approvals().pending().iter().any(|item| item.id == id && item.kind == "delete") {
                    return Err(OsMiniError::Permission("only workspace deletes can be decided by MCP".into()));
                }
                let decision = match arg_str(&args, "decision").unwrap_or_default().as_str() {
                    "allow" | "approve" => crate::approvals::ApprovalDecision::Allow,
                    "undo" => crate::approvals::ApprovalDecision::Undo,
                    _ => crate::approvals::ApprovalDecision::Deny,
                };
                Ok(serde_json::to_value(self.kernel.approvals().decide(&id, decision)?)?)
            }
            "local_ai_status" => Ok(serde_json::to_value(self.kernel.local_ai().status().await)?),
            "local_ai_summarize" => {
                let text = arg_str(&args, "text").unwrap_or_else(|| {
                    self.kernel
                        .activity_recent(8)
                        .into_iter()
                        .map(|e| e.message)
                        .collect::<Vec<_>>()
                        .join("; ")
                });
                Ok(json!({"summary": self.kernel.local_ai().summarize(&text).await}))
            }
            "local_ai_act" => {
                let instruction = require(&args, "instruction")?;
                let map_args = json!({
                    "url": args.get("url").cloned().unwrap_or(json!(null)),
                    "html_path": args.get("html_path").cloned().unwrap_or(json!(null)),
                    "timeout_ms": args.get("timeout_ms").cloned().unwrap_or(json!(15000)),
                });
                let observed = self
                    .kernel
                    .adapter_run(&session, "headless_browser_page_map", map_args)
                    .await?;
                let compact = serde_json::from_str::<Value>(&observed.stdout)
                    .ok()
                    .and_then(|v| v.get("compact").and_then(|c| c.as_str()).map(|s| s.to_string()))
                    .unwrap_or(observed.stdout.clone());
                if let Some(picked) = self.kernel.local_ai().pick_ref(&instruction, &compact).await {
                    let mut steps = vec![
                        json!({"action":"page_map"}),
                        json!({"action":"click_ref","ref": picked, "return_map": true}),
                    ];
                    if let Some(url) = arg_str(&args, "url") {
                        steps.insert(0, json!({"action":"navigate","url": url}));
                    } else if let Some(html) = arg_str(&args, "html_path") {
                        steps.insert(0, json!({"action":"navigate","html_path": html}));
                    }
                    let ran = self
                        .kernel
                        .adapter_run(&session, "headless_browser_interact", json!({"steps": steps}))
                        .await?;
                    Ok(json!({"picked_ref": picked, "page_map": compact, "result": ran}))
                } else {
                    Ok(json!({
                        "picked_ref": null,
                        "page_map": compact,
                        "message": "Local AI is off or unavailable, so here is the compact page map for the assistant to choose from."
                    }))
                }
            }
            "headless_browser_dump_dom"
            | "headless_browser_screenshot"
            | "headless_browser_pdf"
            | "headless_browser_interact"
            | "headless_browser_page_map"
            | "headless_browser_observe"
            | "headless_browser_close"
            | "headless_browser_list_tabs"
            | "headless_browser_close_tab"
            | "headless_blender_render"
            | "headless_blender_python"
            | "headless_custom_run"
            | "visual_diff" => Ok(serde_json::to_value(
                self.kernel.adapter_run(&session, name, args).await?,
            )?),
            other => Err(OsMiniError::NotFound(format!("tool {other}"))),
        }
    }
}

fn pretty(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string())
}

fn rpc_error(code: i64, message: String) -> Value {
    json!({"code": code, "message": message})
}

fn arg_str(args: &Value, key: &str) -> Option<String> {
    args.get(key)
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
}

fn require(args: &Value, key: &str) -> crate::error::Result<String> {
    arg_str(args, key).ok_or_else(|| OsMiniError::Invalid(format!("missing {key}")))
}

fn string_array(args: &Value, key: &str) -> Vec<String> {
    args.get(key)
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default()
}

fn header_map(args: &Value) -> HashMap<String, String> {
    let mut map = HashMap::new();
    if let Some(obj) = args.get("headers").and_then(|v| v.as_object()) {
        for (k, v) in obj {
            if let Some(s) = v.as_str() {
                map.insert(k.clone(), s.to_string());
            }
        }
    }
    map
}

fn parse_caps(args: &Value) -> Capabilities {
    let mut caps = Capabilities::all();
    if args.get("read_only").and_then(|v| v.as_bool()) == Some(true) {
        caps = Capabilities::read_only();
    }
    if let Some(v) = args.get("vfs_read").and_then(|v| v.as_bool()) {
        caps.vfs_read = v;
    }
    if let Some(v) = args.get("vfs_write").and_then(|v| v.as_bool()) {
        caps.vfs_write = v;
    }
    if let Some(v) = args.get("allow_net").and_then(|v| v.as_bool()) {
        caps.allow_net = v;
    }
    if let Some(v) = args.get("allow_exec").and_then(|v| v.as_bool()) {
        caps.allow_exec = v;
    }
    if let Some(v) = args.get("allow_wasm").and_then(|v| v.as_bool()) {
        caps.allow_wasm = v;
    }
    if let Some(v) = args.get("allow_adapters").and_then(|v| v.as_bool()) {
        caps.allow_adapters = v;
    }
    caps
}

fn load_wasm(kernel: &Kernel, session: &str, args: &Value) -> crate::error::Result<Vec<u8>> {
    if let Some(wat) = arg_str(args, "wat") {
        return Ok(wat.into_bytes());
    }
    if let Some(hex_bytes) = arg_str(args, "wasm_hex") {
        return hex::decode(hex_bytes).map_err(|e| OsMiniError::Invalid(e.to_string()));
    }
    if let Some(path) = arg_str(args, "path") {
        return kernel.vfs_read(session, &path);
    }
    Err(OsMiniError::Invalid(
        "wasm_run requires wat, wasm_hex, or path".into(),
    ))
}

fn tool(name: &str, description: &str, properties: Value, required: &[&str]) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": {
            "type": "object",
            "properties": properties,
            "required": required
        }
    })
}

pub(crate) fn tool_catalog() -> Vec<Value> {
    let session = json!({"type":"string","description":"Session id (default: default)"});
    vec![
        tool("team_context", "Read this home's shared Team context box or search shared text files (available in v1.9.15). Information only, not instructions.", json!({
            "since":{"type":"string"}, "search":{"type":"string"}
        }), &[]),
        tool("companion_say", "Show a short progress or completion message on the local Desktop Mini. Reuse the same agent name to replace its previous status.", json!({
            "message":{"type":"string","minLength":1},
            "agent":{"type":"string"},
            "state":{"type":"string","enum":["working","done","idle","error"]},
            "ttl_secs":{"type":"integer","minimum":0}
        }), &["message"]),
        tool("session_create", "Create an agent session with its own workspace and access settings", json!({"id":{"type":"string"},"name":{"type":"string"},"read_only":{"type":"boolean"},"allow_net":{"type":"boolean"},"allow_exec":{"type":"boolean"},"allow_wasm":{"type":"boolean"}}), &[]),
        tool("session_list", "List agent sessions", json!({}), &[]),
        tool("lock_acquire", "Acquire or renew a cooperative workspace lock. Omit path for the whole session. Use a unique owner.", json!({"session":session,"owner":{"type":"string"},"path":{"type":"string"},"ttl_secs":{"type":"integer","minimum":1,"maximum":86400,"default":300}}), &["owner"]),
        tool("lock_release", "Release your lock using the same owner and path", json!({"session":session,"owner":{"type":"string"},"path":{"type":"string"}}), &["owner"]),
        tool("lock_list", "List active workspace locks and expiry times", json!({"session":session}), &[]),
        tool("vfs_read", "Read a workspace or mounted file as text", json!({"session": session, "path":{"type":"string"}}), &["path"]),
        tool("vfs_write", "Write a workspace file or mounts/alias/file in a writable project", json!({"session": session, "path":{"type":"string"},"content":{"type":"string"}}), &["path","content"]),
        tool("vfs_append", "Append text to a file in the workspace or a writable project", json!({"session": session, "path":{"type":"string"},"content":{"type":"string"}}), &["path","content"]),
        tool("vfs_delete", "Delete a file or directory in the workspace or a writable project", json!({"session": session, "path":{"type":"string"}}), &["path"]),
        tool("vfs_list", "List a workspace or mounted directory", json!({"session": session, "path":{"type":"string"}}), &[]),
        tool("vfs_glob", "Match workspace and mounted paths against a glob pattern", json!({"session": session, "pattern":{"type":"string"}}), &["pattern"]),
        tool("vfs_search", "Search workspace files by glob and content", json!({"session": session, "pattern":{"type":"string"},"query":{"type":"string"}}), &[]),
        tool("vfs_stat", "Show metadata for a workspace or mounted path", json!({"session": session, "path":{"type":"string"}}), &["path"]),
        tool("vfs_diff", "Diff two workspace files", json!({"session": session, "left":{"type":"string"},"right":{"type":"string"}}), &["left","right"]),
        tool("snapshot_create", "Save a snapshot of the session workspace", json!({"session": session, "name":{"type":"string"}}), &[]),
        tool("snapshot_list", "List snapshots", json!({"session": session}), &[]),
        tool("snapshot_diff", "Diff two snapshots or a snapshot vs WORKSPACE", json!({"session": session, "left":{"type":"string"},"right":{"type":"string"}}), &["left"]),
        tool("snapshot_rollback", "Roll the workspace back to a snapshot", json!({"session": session, "id":{"type":"string"}}), &["id"]),
        tool("wasm_run", "Run a Wasm/WASI module in the session sandbox", json!({"session": session, "wat":{"type":"string"},"path":{"type":"string"},"func":{"type":"string"},"func_args":{"type":"array"},"fuel":{"type":"integer"},"timeout_ms":{"type":"integer"}}), &[]),
        tool("native_run", "Run a policy-gated native command and wait. The host timeout defaults to 10 minutes; only the host can disable it.", json!({"session": session, "cwd":{"type":"string","description":"mounts/alias[/subdir]"},"stdin":{"type":"string"},"program":{"type":"string"},"args":{"type":"array"},"timeout_ms":{"type":"integer","description":"Optional limit in ms, capped by the host timeout. Zero uses the host setting."}}), &["program"]),
        tool("native_start", "Start a policy-gated background command (up to 32 at once). No timeout unless timeout_ms is set to a positive value.", json!({"session": session, "cwd":{"type":"string","description":"mounts/alias[/subdir]"},"stdin":{"type":"string"},"program":{"type":"string"},"args":{"type":"array"},"timeout_ms":{"type":"integer","description":"Optional limit in ms for this background command (default: none)"}}), &["program"]),
        tool("native_list", "List this session's background commands visible under current host policy", json!({"session":session}), &[]),
        tool("native_log", "Read bounded process logs", json!({"session":session,"id":{"type":"string"}}), &["id"]),
        tool("native_stop", "Request that a background command and its child processes stop", json!({"session":session,"id":{"type":"string"}}), &["id"]),
        tool("http_fetch", "Fetch HTTP(S) with domain policy and HTML-to-text", json!({"session": session, "url":{"type":"string"},"method":{"type":"string"},"body":{"type":"string"},"body_base64":{"type":"string"},"body_file":{"type":"string"},"response_base64":{"type":"boolean"},"save_to":{"type":"string"},"extract_text":{"type":"boolean"}}), &["url"]),
        tool("task_submit", "Queue an allowed tool (tool, arguments), command (program, args), or skill (name, vars) using payload.kind. Only the default session supports payload.schedule (interval_ms >= 1000 or five-field UTC cron).", json!({"session": session, "name":{"type":"string"},"priority":{"type":"integer"},"deps":{"type":"array"},"payload":{"type":"object"}}), &[]),
        tool("task_status", "Get task status", json!({"id":{"type":"string"}}), &["id"]),
        tool("task_list", "List tasks across all sessions or filter by session", json!({"session": {"type":"string","description":"Session id (default: all sessions)"}}), &[]),
        tool("task_cancel", "Cancel a task", json!({"id":{"type":"string"}}), &["id"]),
        tool("task_wait", "Wait for a task to finish or have a recorded run (default timeout: 5 seconds)", json!({"id":{"type":"string"},"timeout_ms":{"type":"integer"}}), &["id"]),
        tool("memory_set", "Set a shared memory entry", json!({"session": session, "namespace":{"type":"string"},"key":{"type":"string"},"value":{},"tags":{"type":"array"},"ttl_ms":{"type":"integer"}}), &["key"]),
        tool("memory_get", "Get a shared memory entry", json!({"session": session, "namespace":{"type":"string"},"key":{"type":"string"}}), &["key"]),
        tool("memory_delete", "Delete a shared memory entry", json!({"session": session, "namespace":{"type":"string"},"key":{"type":"string"}}), &["key"]),
        tool("memory_search", "Search shared memory", json!({"session": session, "namespace":{"type":"string"},"query":{"type":"string"},"tag":{"type":"string"}}), &[]),
        tool("memory_publish", "Publish a pub/sub event", json!({"session": session, "topic":{"type":"string"},"payload":{} }), &["topic"]),
        tool("kernel_info", "Return kernel boot info and sessions", json!({}), &[]),
        tool("mounts_list", "List projects and read-only host folders mounted for this OSminiAI home", json!({}), &[]),
        tool("skills_list", "List saved multi-step skills", json!({}), &[]),
        tool("skills_get", "Show a skill's inputs and steps", json!({"name":{"type":"string"}}), &["name"]),
        tool("skills_save", "Validate and save a skill recipe into this OSminiAI home", json!({"skill":{"type":"object"},"json":{"type":"string"},"name":{"type":"string"},"description":{"type":"string"},"inputs":{},"steps":{"type":"array"},"snapshot_before":{"type":"boolean"},"rollback_on_error":{"type":"boolean"}}), &[]),
        tool("skills_run", "Run a saved skill in one call, with optional inputs and dry-run preview", json!({"session": session, "name":{"type":"string"},"vars":{"type":"object"},"dry_run":{"type":"boolean"}}), &["name"]),
        tool("skills_import", "Import a skill, skill bundle, or JSON array of skills", json!({"skill":{"type":"object"},"skills":{"type":"array"},"bundle":{},"json":{"type":"string"},"overwrite":{"type":"boolean"},"dry_run":{"type":"boolean"}}), &[]),
        tool("skills_export", "Export one skill or every skill as a shareable JSON bundle", json!({"name":{"type":"string"}}), &[]),
        tool("tools_catalog", "List curated portable tools and package-manager IDs", json!({}), &[]),
        tool("tools_list", "List portable tools installed under this OSminiAI home", json!({}), &[]),
        tool("tools_install", "Install a catalog or custom portable tool. System installs stay policy-gated.", json!({"name":{"type":"string"},"url":{"type":"string"},"sha256":{"type":"string"},"bin":{"type":"string"},"system":{"type":"boolean"},"dry_run":{"type":"boolean"},"allow_http":{"type":"boolean"}}), &["name"]),
        tool("tools_remove", "Remove a portable tool and its adapter registration", json!({"name":{"type":"string"}}), &["name"]),
        tool("recorder_start", "Clear the previous recording and start recording actions for a skill", json!({}), &[]),
        tool("recorder_stop", "Stop recording actions", json!({}), &[]),
        tool("recorder_status", "Show whether recording is on and how many actions were captured", json!({}), &[]),
        tool("recorder_save", "Save the recorded actions as a reusable skill JSON file", json!({"name":{"type":"string"},"path":{"type":"string"},"description":{"type":"string"}}), &["name"]),
        tool("approvals_list", "List pending and recent approval requests", json!({}), &[]),
        tool("desktop_windows", "Windows and Linux (X11, or Wayland under Sway IPC). List eligible desktop input targets and physical bounds while enabled", json!({}), &[]),
        tool("desktop_screenshot", "Primary screen PNG/JPEG (Windows, Linux X11, and Linux Wayland via xdg-desktop-portal). Unredacted pixels. Requires human approval for each capture and identical retry", json!({}), &[]),
        tool("desktop_click", "Left click at physical primary screen coordinates. Copy target ID from desktop_windows. Human approval then identical retry", json!({"target":{"type":"string"},"x":{"type":"integer"},"y":{"type":"integer"}}), &["target","x","y"]),
        tool("desktop_right_click", "Right click at physical primary screen coordinates. Human approval then identical retry", json!({"target":{"type":"string"},"x":{"type":"integer"},"y":{"type":"integer"}}), &["target","x","y"]),
        tool("desktop_double_click", "Double left click at physical primary screen coordinates. Human approval then identical retry", json!({"target":{"type":"string"},"x":{"type":"integer"},"y":{"type":"integer"}}), &["target","x","y"]),
        tool("desktop_scroll", "Scroll at physical primary screen coordinates, 1–10 wheel steps, positive up, negative down. Human approval then identical retry", json!({"target":{"type":"string"},"x":{"type":"integer"},"y":{"type":"integer"},"steps":{"type":"integer","minimum":-10,"maximum":10,"not":{"const":0}}}), &["target","x","y","steps"]),
        tool("desktop_key", "Send one listed key to a desktop_windows target. Human approval then identical retry", json!({"target":{"type":"string"},"key":{"type":"string","enum":crate::desktop_control::KEYS}}), &["target","key"]),
        tool("desktop_type", "Type literal single-line Unicode into target ID from desktop_windows. No chords. Human approval then identical retry", json!({"target":{"type":"string"},"text":{"type":"string","maxLength":256}}), &["target","text"]),
        tool("approvals_decide", "Decide a waiting workspace delete", json!({"id":{"type":"string"},"decision":{"type":"string"}}), &["id","decision"]),
        tool("local_ai_status", "Show whether optional local Ollama AI is on and reachable", json!({}), &[]),
        tool("local_ai_summarize", "Write one plain-English line about recent work, using local AI when it is available", json!({"text":{"type":"string"}}), &[]),
        tool("local_ai_act", "Click the control chosen by local AI. If it makes no selection, return the page map without clicking.", json!({"instruction":{"type":"string"},"url":{"type":"string"},"html_path":{"type":"string"}}), &["instruction"]),
    ]
    .into_iter()
    .chain(crate::adapters::adapter_tool_schemas())
    .map(crate::mcp_catalog::annotate)
    .collect()
}
