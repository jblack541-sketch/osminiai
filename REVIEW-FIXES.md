# Review fixes for VD-110 (easy install / connect / guide / auto-update)

Worktree: /workspace/osminiai-easy-install. Spec: SPEC-easy-install.md (read it for context).
Build env: export HOME=/home/box PATH=/home/box/.rustup/toolchains/stable-x86_64-unknown-linux-gnu/bin:$PATH CARGO_TARGET_DIR=/var/tmp/osminiai-easy-install-target
Do not commit or push. Never read or write real agent configs in /home/box (~/.claude*, ~/.codex, ~/.gemini, ~/.config/opencode, ~/.cursor, ~/.config/Code). For any manual run, use a temp HOME under /var/tmp/osminiai-easy-install-home and set HOME, USERPROFILE, XDG_CONFIG_HOME, CODEX_HOME, CLAUDE_CONFIG_DIR, GEMINI_CLI_HOME, APPDATA, LOCALAPPDATA to it. Do not touch other worktrees or /var/tmp/rcwt.

Fix these review findings:

1. JSONC: OpenCode's default config is opencode.jsonc and commonly has // comments (the real one on this box does). VS Code mcp.json also allows comments and trailing commas. src/connect.rs currently refuses with "Cannot safely edit JSON". Support JSONC: parse comments and trailing commas, and when editing, preserve the user's comments and formatting by doing a minimal text edit (insert/replace/remove only the "osminiai" entry inside the right object, creating the object if missing) rather than re-serializing the whole file. If a minimal edit is impossible, fall back to a clear error. Add tests with comments and trailing commas.

2. connect must not silently rewrite a config through the agent's CLI in a way that loses data; keep backups. Also: when the CLI path is used, make sure the CLI runs with the same HOME/env (it does inherit env; just verify). If the agent CLI is a Windows .cmd shim, Command::new works for .cmd? On Windows, std::process::Command can run .cmd via cmd; verify or prefer direct file edit on Windows for .cmd shims.

3. Instructions block (src/connect.rs block()) is too thin. Make it a short, useful "How to use OSminiAI" for agents: what OSminiAI is (private workspace folders, undo snapshots, skills, headless browser/Blender adapters, MCP server), how to read the full guide (MCP resource osminiai://guide or prompt osminiai_guide, or run `osminiai guide`), key safety notes (work inside the workspace, snapshot before risky edits, ask before changing things outside), and the version. Keep markers.

4. Guide: in markdown output, skip printing "--help" lines for every command (noise). Make sure adapter descriptions are readable.

5. Auto-update (src/auto_update.rs): review carefully for these requirements and fix gaps:
   - never apply in the middle of a running command or MCP session: applying only at startup before work is OK, but if ANOTHER osminiai process from the same install is running (e.g. a long MCP session or the desktop app), switching should not break it. On Linux switching a symlink is safe for running processes; on Windows, renaming a junction 'current' while a process runs from it may fail or break DLL loads from osminibrowser. Check and if unsafe, defer applying while other processes run from the install dir.
   - Managed install detection relies on .osminiai-version marker written by install scripts; confirm locate() works when current is a symlink (canonicalize resolves it to versions/<v>) and when it is a junction on Windows.
   - Staged managed update must include the whole bundle (osminibrowser/, skills/, vrooom/), not just the binary. Check extract path: extract_osminiai_binary extracts the archive; confirm the bundle dir includes everything and permissions are kept.
   - Rollback for managed installs picks "others" by mtime; make it deterministic (record previous version in state).
   - `osminiai update --rollback` when auto is off should still work.
   - Background worker must not pop a console window on Windows (CREATE_NO_WINDOW) — check.
   - When auto is off, startup overhead must be negligible.

6. install.sh: `sed -i --follow-symlinks` is GNU-only; fine for Linux but make uninstall robust. `--version` without a value should give a clear error. Verify the checksum comparison treats the filename with an optional leading '*' (binary mode marker) correctly. Verify `curl ... | sh` works (no reliance on $0 being a file).
   install.ps1: check PowerShell 5.1 compatibility (e.g. no PS7-only operators). Check `irm | iex` path: param defaults read env vars, good. Make sure uninstall removes the Start Menu shortcut even if the target path differs in casing.

7. Add/keep tests. Run full `cargo test` and `cargo build --target x86_64-pc-windows-gnu --bins` and fix errors.
Write/update EASY-INSTALL-NOTES.md summarizing the implementation and anything incomplete.
