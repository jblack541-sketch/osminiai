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
    let use_first = "**Use OSminiAI's built-in features whenever they can do the job.** OSminiAI's browser, workspace, snapshots, skills, portable tools and Team features are designed to work together. Check what OSminiAI offers before reaching for a separate tool.\n\n| What you want to do | What to use in OSminiAI |\n| --- | --- |\n| Take a picture of a web page | `osminiai skills run page-snapshot --var url=<URL>` |\n| See a page's buttons, links and fields | `osminiai browser page-map <URL>` |\n| Read or use a web page without opening a browser window | `osminiai adapters list` and `osminiai adapters run <tool>` |\n| Compare two pictures or check if a picture is blank | `osminiai visual diff <BEFORE> <AFTER>` and `osminiai visual check <IMAGE>` |\n| Save a restore point and undo changes | `osminiai snapshot create <NAME>`, `osminiai snapshot list` and `osminiai snapshot rollback <ID>` |\n| Repeat a job | `osminiai skills` and `osminiai record` |\n| Add a portable tool | `osminiai tools` |\n| Check what is wrong or missing | `osminiai doctor` |\n| Send progress updates and read replies | `osminiai team post` and `osminiai team inbox` |\n| Save, download or send a result | **Save / send** in the dashboard, or `offer_file` for in-app agents |\n| Use free or private AI, or choose an AI model | Free AI Stack switchboard (router), or **Recommend a model** in **Agents** |\n\n**Logged-in websites:** Use OSminiAI for these too. **Keep logins** remembers website sign-ins. It is off by default and needs the owner's agreement. During setup, offer to turn it on instead of using a separate browser. Turn it on with `osminiai host keep-login <session>` or **Keep logins** in **Host settings**. The owner signs in once per site inside OSminiAI's private browser profile for that session (a website may ask again later). Anyone using that session can act as the signed-in user. To remove the saved logins and turn this off, with the owner's OK, use **Forget logins** in **Host settings** or `osminiai host forget-logins <session>`.\n\n**When to use another tool:** When OSminiAI cannot do a job, use another tool and explain why. **Known problem on Linux ARM64 (1.9.16):** this download does not include OSminiAI's own browser or the VROOOM renderer. If Chromium or another compatible browser is already installed on the computer, OSminiAI uses that browser, so keep using OSminiAI's browser commands. Without VROOOM, the browser draws 3D graphics itself. Only if no compatible browser is available should you use another tool for browser work, and explain why.\n\nSee https://osminiai.org/agents.md#use-osminiai-first for more details.";
    let start = format!("Use OSminiAI's built-in features whenever they can do the job instead of separate tools. Run `osminiai connect --list`, then `osminiai connect <agent>` and restart the agent. For manual MCP setup use stdio with `osminiai mcp`. Start with kernel_info and vfs_list before editing. For Team, use Add agent on the dashboard and share the code privately. Run `osminiai team join --code-stdin` on the agent machine. {team} Click Mini to chat. See https://osminiai.org/agents.md for when and how to use each capability. Check with `osminiai update --check` or enable daily checks with `osminiai update --auto on`.");
    if machine {
        return json!({
            "version": version,
            "use_osminiai_first": use_first,
            "quick_start": start,
            "commands": commands,
            "tools": tools,
            "adapters": adapters,
        })
        .to_string();
    }
    let mut md = format!("# OSminiAI {version}\n\n## Use OSminiAI first\n\n{use_first}\n\n{start}\n");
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
        assert!(md.contains("## Use OSminiAI first"));
        assert!(md.contains("keep-login"));
        assert!(md.contains("ARM64"));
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
        assert!(parsed["use_osminiai_first"]
            .as_str()
            .unwrap()
            .contains("Use OSminiAI's built-in features"));
        assert!(parsed["use_osminiai_first"].as_str().unwrap().contains("keep-login"));
        assert!(parsed["use_osminiai_first"].as_str().unwrap().contains("ARM64"));
        assert!(json_str.contains("osminiai connect") && json_str.contains("vfs_read"));
    }
}

#[cfg(test)]
mod agent_docs_tests {
    use super::*;

    const CORE: &str = include_str!("../docs/agents.md");
    const INDEX: &str = include_str!("../docs/llms.txt");
    const DETAILS: [(&str, &str); 4] = [
        (
            "agent-workspaces.md",
            include_str!("../docs/agent-workspaces.md"),
        ),
        (
            "agent-automation.md",
            include_str!("../docs/agent-automation.md"),
        ),
        ("agent-team.md", include_str!("../docs/agent-team.md")),
        ("agent-setup.md", include_str!("../docs/agent-setup.md")),
    ];

    fn mentioned(docs: &str, name: &str) -> bool {
        let word = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
        docs.match_indices(name).any(|(start, _)| {
            let before = docs[..start].chars().next_back();
            let after = docs[start + name.len()..].chars().next();
            !before.is_some_and(word) && !after.is_some_and(word)
        })
    }

    fn commands(cmd: &Command, path: &str, out: &mut Vec<String>) {
        for child in cmd.get_subcommands() {
            if child.get_name() == "help" {
                continue;
            }
            let next = format!("{path} {}", child.get_name());
            out.push(next.clone());
            commands(child, &next, out);
        }
    }

    #[test]
    fn agent_guide_mentions_every_cli_command_and_mcp_tool() {
        let mut docs = CORE.to_string();
        for (page, text) in DETAILS {
            docs.push('\n');
            docs.push_str(text);
            assert!(CORE.contains(page), "docs/agents.md does not link to {page}");
            assert!(INDEX.contains(page), "docs/llms.txt does not link to {page}");
        }

        let mut cmd = crate::cli::Cli::command();
        cmd.build();
        let mut names = Vec::new();
        commands(&cmd, "osminiai", &mut names);
        for tool in crate::mcp::tool_catalog() {
            names.push(tool["name"].as_str().expect("MCP tool name").to_string());
        }
        for prompt in crate::mcp_catalog::PROMPTS {
            names.push(prompt.0.to_string());
        }
        names.push("osminiai://guide".to_string());

        let missing: Vec<_> = names
            .iter()
            .filter(|name| !mentioned(&docs, name))
            .cloned()
            .collect();
        assert!(
            missing.is_empty(),
            "Document these in docs/agents.md or its linked agent pages:\n{}",
            missing.join("\n")
        );
    }

    #[test]
    fn agent_guide_matching_requires_whole_names() {
        let docs = "Run `osminiai host desktop-add app` or call `vfs_read_extra`.";
        assert!(mentioned(docs, "osminiai host desktop-add"));
        assert!(!mentioned(docs, "osminiai host desktop"));
        assert!(!mentioned(docs, "vfs_read"));
    }
}
