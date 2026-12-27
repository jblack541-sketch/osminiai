# VD-110 spec: OSminiAI easy install, connect, guide, headless auto-update

You are working in the git worktree /workspace/osminiai-easy-install (branch wip/vfx/easy-install, based on v1.8.6 = 011adfc).
Build with: export PATH=$HOME/.rustup/toolchains/stable-x86_64-unknown-linux-gnu/bin:$PATH ; export CARGO_TARGET_DIR=/var/tmp/osminiai-easy-install-target
(If HOME is not /home/box, use /home/box/.rustup/...)
Windows cross target x86_64-pc-windows-gnu is installed (linker x86_64-w64-mingw32-gcc). Cross-compile check with it.
Do NOT commit, push, tag, release, deploy, or touch anything outside this worktree, /var/tmp/osminiai-easy-install-target and /var/tmp/osminiai-easy-install-home.
Never read or write the real agent configs on this machine (~/.claude*, ~/.codex, ~/.gemini, ~/.config/opencode, ~/.cursor, ~/.config/Code). In tests always set HOME/USERPROFILE and the agent env overrides to temp dirs under /var/tmp/osminiai-easy-install-home.
Do not touch /workspace/osminiai-agent-feed or /workspace/osminiai-qa-gaps or /var/tmp/rcwt.
OSminiAI is a product for all users: nothing may be tied to our own machines, paths, Tailscale, etc.

Release facts (v1.8.6, GitHub jblack541-sketch/osminiai):
- assets: osminiai-v<ver>-linux-x86_64.tar.gz (top dir osminiai-v<ver>-linux-x86_64/ containing osminiai, osminibrowser/, skills/, vrooom/, docs, adapters.json), osminiai-v<ver>-win64.zip (top dir osminiai-v<ver>-win64/ containing osminiai.exe, OSminiAI-Desktop.exe, osminibrowser/, skills/, ...), SHA256SUMS.txt (lines "<sha256>  <filename>").
- Latest: https://github.com/jblack541-sketch/osminiai/releases/latest (redirects to /releases/tag/vX) and the API https://api.github.com/repos/jblack541-sketch/osminiai/releases/latest. src/updater.rs already has version parsing, SHA256SUMS parsing, verified download, extraction (platform_asset_name, parse_sha256sums, verify_archive_sha256, fetch_latest_release, extract_*), and respects OSMINIAI_NO_UPDATE and OSMINIAI_UPDATE_API. Reuse it.
- The bundled osminibrowser/ and skills/ are found relative to the real binary's directory, so the launcher must exec the real binary (or be a symlink; current_exe resolves symlinks on Linux). On this box ~/.local/bin/osminiai is an existing launcher script owned by the bot rollout; install scripts must not clobber a ~/.local/bin/osminiai they did not create unless it is our own launcher or a symlink into our install dir (back it up instead, and say so).

## 1. One-line install scripts
Create scripts/install.sh and scripts/install.ps1 (also copied to the site later; keep them identical-purpose).
install.sh (POSIX sh, works with `curl -fsSL https://osminiai.org/install.sh | sh`; also support being run as a file with args; when piped, args can come via env vars OSMINIAI_VERSION, OSMINIAI_UNINSTALL=1, or `sh -s -- --version X`):
- Detect Linux x86_64 (clear error otherwise; mention macOS/ARM not supported yet).
- Resolve version: latest via GitHub releases/latest redirect (curl -fsSLI -o /dev/null -w '%{url_effective}'), fallback to API; --version X.Y.Z pins.
- Download asset + SHA256SUMS.txt into a temp dir, verify sha256 (sha256sum or shasum -a 256); abort on mismatch, never install unverified.
- Install per-user, no sudo: extract to ~/.local/share/osminiai/versions/<ver>/ (contents of the top dir), point ~/.local/share/osminiai/current at it (symlink; if symlinks fail, use a copy), write launcher ~/.local/bin/osminiai that execs ~/.local/share/osminiai/current/osminiai "$@". Keep the previous version dir for rollback (keep at most current + previous; remove older ones that we installed).
- Upgrade in place: re-running installs the newer version and switches current; idempotent if already current.
- --uninstall removes versions, current, and our launcher (only if it is ours), and removes the PATH line we added if any. Leave user data (.osminiai workspaces) alone and say so.
- If ~/.local/bin is not on PATH, add a guarded line to the user's shell profile (~/.profile, and ~/.bashrc if it exists) between marker comments, and tell the user to open a new terminal.
- Options: --version X, --uninstall, --help, --prefix DIR (optional), --no-modify-path.
- Print plain next steps: run `osminiai --version`, `osminiai guide`, `osminiai connect --list`, `osminiai connect --all`, how to uninstall, how to enable auto-update (`osminiai update --auto on`).
- Allow overriding download base with OSMINIAI_DOWNLOAD_BASE (for tests/mirrors), default https://github.com/jblack541-sketch/osminiai/releases/download.
install.ps1 (Windows PowerShell 5.1+ compatible, run as `irm https://osminiai.org/install.ps1 | iex`; support params -Version, -Uninstall, -NoPath via env OSMINIAI_VERSION / OSMINIAI_UNINSTALL when run via irm|iex):
- Download latest (or pinned) win64 zip + SHA256SUMS.txt, verify with Get-FileHash -Algorithm SHA256.
- Install to %LOCALAPPDATA%\OSminiAI\versions\<ver>\, make %LOCALAPPDATA%\OSminiAI\current the active copy. Prefer a directory junction (New-Item -ItemType Junction, no admin needed) — but note the binary must find osminibrowser next to itself; junctions resolve fine. If junction fails, copy.
- If the app is running from the install dir during upgrade, handle locked files gracefully (stage and tell the user to close OSminiAI), don't corrupt.
- Add %LOCALAPPDATA%\OSminiAI\current to the USER Path (registry HKCU\Environment via [Environment]::SetEnvironmentVariable(...,'User')), idempotent, preserving REG_EXPAND_SZ and existing entries. Broadcast isn't required; tell user to open a new terminal.
- Start Menu shortcut: %APPDATA%\Microsoft\Windows\Start Menu\Programs\OSminiAI.lnk -> current\OSminiAI-Desktop.exe (WScript.Shell COM), working dir = current.
- -Uninstall removes versions/current, the shortcut, and our PATH entry only.
- Same plain next steps. No admin, no window popups beyond the console it runs in.
Also add a short "Install" section to README.md and CHANGELOG.md (under Unreleased).
Add a test script scripts/test-install.sh that runs install.sh against the real release in a temp HOME (used by reviewer).

## 2. osminiai connect <agent> / disconnect
New module src/connect.rs + CLI:
  osminiai connect <agent> [--dry-run] [--instructions] [--project] [--binary PATH]
  osminiai connect --list [--json]
  osminiai connect --all [--dry-run] [--instructions]
  osminiai disconnect <agent> [--dry-run] [--instructions]
  osminiai disconnect --all
Agents and configs (verified on this box by running each CLI's own mcp add in a temp HOME):
- claude (Claude Code): has `claude mcp add -s user osminiai -- <abs> mcp`; writes ~/.claude.json top-level "mcpServers": {"osminiai": {"type":"stdio","command":abs,"args":["mcp"],"env":{}}}. Remove: `claude mcp remove -s user osminiai`. Instructions file: ~/.claude/CLAUDE.md.
- codex (Codex CLI): `codex mcp add osminiai -- <abs> mcp`; writes $CODEX_HOME or ~/.codex/config.toml [mcp_servers.osminiai] command/args. Remove: `codex mcp remove osminiai`. Instructions: ~/.codex/AGENTS.md.
- gemini (Gemini CLI): `gemini mcp add -s user osminiai <abs> mcp`; writes ~/.gemini/settings.json "mcpServers". Remove: `gemini mcp remove -s user osminiai`. Instructions: ~/.gemini/GEMINI.md.
- opencode: `opencode mcp add osminiai -- <abs> mcp` works non-interactively; writes $XDG_CONFIG_HOME/opencode/opencode.jsonc (or opencode.json) "mcp": {"osminiai": {"type":"local","command":[abs,"mcp"]}}. No remove command: edit the file to remove, preserving other content/comments if possible (if JSONC with comments, do a careful edit or refuse with a clear message rather than destroying comments). Instructions: ~/.config/opencode/AGENTS.md.
- cursor: no CLI. ~/.cursor/mcp.json "mcpServers": {"osminiai": {"command": abs, "args": ["mcp"]}}.
- vscode (VS Code / GitHub Copilot): user mcp.json: Linux ~/.config/Code/User/mcp.json, Windows %APPDATA%\Code\User\mcp.json, macOS ~/Library/Application Support/Code/User/mcp.json; format {"servers": {"osminiai": {"type": "stdio", "command": abs, "args": ["mcp"]}}}.
- claude-desktop: config Linux ~/.config/Claude/claude_desktop_config.json, Windows %APPDATA%\Claude\claude_desktop_config.json, macOS ~/Library/Application Support/Claude/claude_desktop_config.json; "mcpServers" same as cursor.
- Also support project scope with --project where meaningful (Claude .mcp.json, Cursor .cursor/mcp.json, VS Code .vscode/mcp.json, Gemini .gemini/settings.json) — optional.
Use the agent's own mcp add command when the agent binary is on PATH (it is the most format-correct); otherwise (or if it fails) edit the config file directly. Direct edits: write a timestamped backup next to the file first (<file>.osminiai-backup-<ts>), merge (keep all other keys and other servers), write atomically (temp + rename), idempotent (if already pointing at the same binary, report "already connected" and change nothing). Preserve JSON formatting reasonably (serde_json pretty). For TOML, avoid adding a heavy dependency if possible; a minimal, safe section-level edit of [mcp_servers.osminiai] is fine (replace that table only), or add toml_edit if already in Cargo.lock.
Absolute path: default to the current executable's real path (std::env::current_exe, canonicalize); --binary overrides. On Windows use the path as-is.
--list shows each agent: detected? (binary on PATH or config dir exists), connected? (config contains osminiai), config path, method (cli/file).
disconnect removes only the osminiai entry, with backup, idempotent.
--instructions (only with this flag, or after the user ticks a checkbox in the UI): add a short "How to use OSminiAI" block to the agent's instructions file between markers:
  <!-- osminiai:instructions:start vX.Y.Z -->  ... <!-- osminiai:instructions:end -->
  (use the marker syntax appropriate for the file; HTML comments are fine in md). If a block exists, replace it in place (updates when version changes); disconnect --instructions removes it. Create the file if missing. Never touch text outside the markers. Backup first.
--dry-run prints what would change (target file, command, before/after entry) and writes nothing.
Respect env overrides for config locations where the agents do (CODEX_HOME, XDG_CONFIG_HOME, CLAUDE_CONFIG_DIR if Claude supports it — check), and HOME/USERPROFILE.

Desktop UI: in src/ui.html Agents panel (around the "Install agents" details, lines ~195-230 and renderInstallers ~871), add a "Connect to OSminiAI" area listing agents with status and a Connect / Disconnect button each, plus "Connect all", and a checkbox "Also add short usage instructions to the agent's instructions file" (off by default). Back it with companion API endpoints (e.g. GET /api/companion/connect, POST /api/companion/connect {agent, instructions}, POST /api/companion/disconnect) that call the same Rust code. Follow existing endpoint auth/localhost checks in the companion hub. Plain-language help text for first-time users.

## 3. osminiai guide
  osminiai guide [--format md|json]   (default md)
Generated from the binary itself: clap CommandFactory (src/cli.rs uses clap derive) to list commands, subcommands, args and help text; MCP tool catalog (tool_catalog() in src/mcp.rs is private — expose a pub(crate)/pub fn listing tool names + descriptions); adapters from adapters.json / kernel adapters list (names + what they do). Include version (env!("CARGO_PKG_VERSION")), quick start for agents, MCP setup line, connect, update. Concise.
Expose via MCP: resource uri "osminiai://guide" (resources/list + resources/read, markdown) and prompt "osminiai_guide" (prompts/list + prompts/get). See src/mcp_catalog.rs.

## 4. Headless / CLI auto-update
- osminiai update --auto on|off  (persist in a small state file in the install dir or user config dir, e.g. next to the install: <install root>/update-state.json; choose a per-user location that works for both script installs and manual installs), osminiai update --auto status, osminiai update --rollback, keep existing `osminiai update` and `--check`.
- When auto is on: at most once per 24h, at startup of CLI commands and `osminiai mcp`, check latest in the background with a short timeout; download + verify SHA256; stage the new version. Never swap the running binary mid-command or mid MCP session: apply the staged update at the NEXT start, before doing any work (for script installs: switch the `current` link/junction to the new version dir and keep the previous version for rollback; for a plain manual install, replace atomically where the OS allows, keeping <exe>.previous). Use a lock so concurrent starts don't race.
- Rollback: `osminiai update --rollback` switches back to the previous version.
- OSMINIAI_NO_UPDATE (already honored by env_disables_update) disables checks and applying staged updates. Also skip for `osminiai update` itself? no, fine.
- Auto-update default OFF. Must not slow normal commands noticeably when off (no network, minimal file reads).
- Never pop windows on Windows (background processes must use CREATE_NO_WINDOW if any are spawned).

## Tests
Add unit tests (config merge idempotency, backup creation, instructions block insert/update/remove, guide generation contains commands and tools, MCP resource/prompt, auto-update state, sha parsing). Run cargo test (full suite) and cargo build --target x86_64-pc-windows-gnu. Fix warnings you introduce.
Write a short summary at /workspace/osminiai-easy-install/EASY-INSTALL-NOTES.md of what you built, commands, and anything incomplete.
