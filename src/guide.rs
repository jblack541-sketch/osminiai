use crate::adapters::{BlenderAdapter, BrowserAdapter, HeadlessAdapter};
use clap::{ArgAction, Command, CommandFactory};
use serde_json::{json, Value};

fn collect(cmd: &Command, path: String, out: &mut Vec<Value>) {
    let args = cmd
        .get_arguments()
        .filter(|a| {
            !a.is_hide_set()
                && (path == "osminiai" || !a.is_global_set())
                && a.get_id() != "help"
                && !matches!(
                    a.get_action(),
                    ArgAction::Help | ArgAction::HelpShort | ArgAction::HelpLong
                )
        })
        .map(|a| match a.get_help().map(|h| h.to_string()) {
            Some(help) if !help.is_empty() => format!("{a} — {help}"),
            _ => format!("{a}"),
        })
        .collect::<Vec<_>>();
    out.push(json!({
        "name": path,
        "description": cmd.get_about().map(|a| a.to_string()).unwrap_or_default(),
        "args": args,
    }));
    for child in cmd
        .get_subcommands()
        .filter(|c| !c.is_hide_set() && c.get_name() != "help")
    {
        collect(child, format!("{path} {}", child.get_name()), out);
    }
}

pub fn render(machine: bool) -> String {
    let mut commands = vec![];
    let mut cmd = crate::cli::Cli::command();
    cmd.build();
    collect(&cmd, "osminiai".into(), &mut commands);
    let tools = crate::mcp::tool_catalog()
        .into_iter()
        .map(|t| json!({"name": t["name"], "description": t["description"]}))
        .collect::<Vec<_>>();
    let config: Value = serde_json::from_str(include_str!("../adapters.json")).unwrap();
    let mut adapters = vec![];
    let built_in: [(&dyn HeadlessAdapter, &str); 2] = [
        (
            &BrowserAdapter,
            "Headless web browser automation (DOM dump, screenshots, PDF, page map, observe, interactive sessions)",
        ),
        (
            &BlenderAdapter,
            "Headless Blender 3D rendering and Python scene automation",
        ),
    ];
    for (a, summary) in built_in {
        adapters.push(json!({
            "name": a.name(),
            "description": format!("{summary}. Tools: {}", a.tools().join(", ")),
        }));
    }
    if let Some(custom) = config.get("custom").and_then(Value::as_array) {
        for a in custom {
            let name = a.get("name").and_then(Value::as_str).unwrap_or("custom");
            let binary = a.get("binary").and_then(Value::as_str).unwrap_or(name);
            let flags: Vec<&str> = a
                .get("allowed_flags")
                .and_then(Value::as_array)
                .map(|arr| arr.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            let description = if flags.is_empty() {
                format!("Custom headless CLI adapter running `{binary}`.")
            } else {
                format!(
                    "Custom headless CLI adapter running `{binary}` (allowed flags: {}).",
                    flags.join(", ")
                )
            };
            adapters.push(json!({
                "name": name,
                "description": description,
            }));
        }
    }
    let version = env!("CARGO_PKG_VERSION");
    let team = crate::companion::team::INSTRUCTIONS;
    let start = format!("Run `osminiai connect --list`, then `osminiai connect <agent>` and restart the agent. For manual MCP setup use stdio with `osminiai mcp`. Start with kernel_info and vfs_list before editing. For Team, use Add agent on the dashboard and share the code privately. Run `osminiai team join --code-stdin` on the agent machine. {team} Click Mini to chat. Check with `osminiai update --check` or enable daily checks with `osminiai update --auto on`.");
    if machine {
        return json!({
            "version": version,
            "quick_start": start,
            "commands": commands,
            "tools": tools,
            "adapters": adapters,
        })
        .to_string();
    }
    let mut md = format!("# OSminiAI {version}\n\n{start}\n");
    for (title, rows) in [
        ("Commands", commands),
        ("MCP tools", tools),
        ("Adapters", adapters),
    ] {
        md.push_str(&format!("\n## {title}\n"));
        for r in rows {
            md.push_str(&format!(
                "\n- `{}` — {}",
                r["name"].as_str().unwrap(),
                r["description"].as_str().unwrap_or_default()
            ));
            if let Some(args) = r["args"].as_array() {
                for arg in args {
                    md.push_str(&format!("\n  - {}", arg.as_str().unwrap()));
                }
            }
        }
        md.push('\n');
    }
    md
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_omits_help_noise_and_formats_adapters_readably() {
        let md = render(false);
        assert!(md.contains("osminiai connect"));
        assert!(md.contains("vfs_read"));
        assert!(!md.contains("--help"));
        assert!(md.contains("Headless web browser automation"));
        assert!(md.contains("Headless Blender 3D rendering"));
        assert!(md.contains("running `ffmpeg` (allowed flags: -y, -i, -vf, -vn, -an)"));
        assert!(!md.contains("[\"-y\""));

        let json_str = render(true);
        let parsed: Value = serde_json::from_str(&json_str).unwrap();
        assert_eq!(parsed["version"], env!("CARGO_PKG_VERSION"));
        assert!(json_str.contains("osminiai connect") && json_str.contains("vfs_read"));
    }
}
