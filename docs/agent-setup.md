# OSminiAI setup and maintenance

## Use OSminiAI first

**Use OSminiAI's built-in features whenever they can do the job.** OSminiAI's browser, workspace, snapshots, skills, portable tools and Team features are designed to work together. Check what OSminiAI offers before reaching for a separate tool. See [the list of OSminiAI features](agents.md#use-osminiai-first) for web page pictures and controls, other browser work, picture checks, restore points, repeated jobs, portable tools, troubleshooting, Team updates, saving and sending files, and choosing an AI model.

- **Logged-in websites:** Use OSminiAI for websites that need a sign-in too. **Keep logins** remembers website sign-ins. It is off by default and needs the owner's agreement. During setup, offer to turn it on instead of using a separate browser. Turn it on with `osminiai host keep-login <session>` or **Keep logins** in **Host settings**. The owner signs in once per site inside OSminiAI's private browser profile for that session (a website may ask again later). Anyone using that session can act as the signed-in user. To remove the saved logins and turn this off, with the owner's OK, use **Forget logins** in **Host settings** or `osminiai host forget-logins <session>`.
- **When to use another tool:** When OSminiAI cannot do a job, use another tool and explain why. Linux ARM64 includes the bundled OSminiBrowser and VROOOM. Blender has no official Linux ARM64 build, so run heavy Blender renders on the person's own PC with Blender installed. Keep following the existing safety, privacy, approval and cost rules.

For agent proposals, model recommendations, Save/Download/Send, approved cloud GPU jobs and free cloud server setup, follow the [dashboard guide for agents](agents.md#helping-the-owner-in-the-dashboard). Never print keys or `.env` contents.

Use this guide to install OSminiAI, configure a home, register MCP clients, run diagnostics, manage updates/rollbacks, log local usage, and run the dashboard, stdio MCP, or HTTP daemon. For Team messaging, routing, wakes, and the context box (in v1.9.15), see [agent-team.md](agent-team.md).

Run commands yourself on the user's machine, as that user. Use the same writable `OSMINIAI_HOME` for every command (defaults to `./.osminiai` in the working directory; `osminiai host` prefers the running app's home). Keep credentials, invitations, and webhook secrets out of transcripts.

## Install and uninstall (`scripts/install.sh`, `scripts/install.ps1`)

**When to use:** Install OSminiAI per user without launching a UI, or remove the managed installation.

**Example:**

```sh
# Linux x86_64 or Linux ARM64 (Ubuntu 24.04 or newer):
curl -fsSL https://osminiai.org/install.sh | sh

# Uninstall on Linux (preserves .osminiai workspaces):
sh scripts/install.sh --uninstall
```

```powershell
# Windows x64 (PowerShell):
powershell.exe -NoProfile -NonInteractive -WindowStyle Hidden -Command "`$ErrorActionPreference='Stop'; irm https://osminiai.org/install.ps1 | iex"

# Uninstall on Windows x64 (preserves .osminiai workspaces):
.\scripts\install.ps1 -Uninstall
```

From a trusted checkout use `powershell.exe -NoProfile -NonInteractive -WindowStyle Hidden -File .\scripts\install.ps1` or `sh scripts/install.sh`.

**Returns:** Text status lines; exits `0` on success and nonzero on failure. With a shell pipeline, check `curl` exit status using `pipefail` where available.

**Limits:**
- Supported platforms: Windows x64, Linux x86_64, and Linux ARM64 (`aarch64`, Ubuntu 24.04 or newer, including the bundled OSminiBrowser and the VROOOM renderer). macOS has no native release; on a Mac with an existing Linux VM, run the Linux installer **inside that VM** (do not install the Linux archive as a native Mac binary). A macOS agent can still connect to a Team host over HTTP.
- Installers fetch the release's `SHA256SUMS.txt` and verify archive digests before extraction, aborting on missing checksums or mismatch. For independent verification compare with `Get-FileHash -Algorithm SHA256 FILE` or `sha256sum FILE`. Checksum checks do not authenticate a downloaded script; inspect or pin scripts separately if required.
- Custom locations: `OSMINIAI_PREFIX=/opt/my-user-folder sh scripts/install.sh` or `$env:OSMINIAI_PREFIX='D:\Apps'; .\scripts\install.ps1`. Defaults are `~/.local` (uses `bin` and `share/osminiai`) and `%LOCALAPPDATA%` (appends `OSminiAI`). Keep the same prefix for future updates and removal.
- Optional env vars: `OSMINIAI_NO_PATH=1` leaves `PATH` unchanged; `OSMINIAI_VERSION=1.9.16` pins a published version; `OSMINIAI_UNINSTALL=1` uninstalls when re-running the site installer (clear it before reinstalling).
- Refresh `PATH` in your process (adding `<prefix>/bin` or `<prefix>\OSminiAI\current`) and verify `osminiai --version` before continuing.
- Uninstall removes managed binaries/versions/staging, restores any backed-up Linux launcher, removes OSminiAI PATH entries and Windows Desktop/Start Menu/Startup shortcuts, and leaves `.osminiai` workspaces intact.

**When NOT to use:** Do not re-run the installer just to reset workspace state or toggle Windows shortcuts; use `osminiai setup` instead.

## Home setup (`osminiai setup`)

**When to use:** Create the `OSMINIAI_HOME` directory and optionally configure shortcuts, Start menu / application menu entries, autostart, Windows `PATH`, or Mini voice models.

**Example:**

```sh
osminiai setup --yes --json
osminiai setup --shortcut --autostart --yes --json
osminiai setup --voice --yes --json
osminiai setup --uninstall --yes --json
```

**Returns:** JSON `{"ok":true,"home":"..."}` plus `"path"`, `"shortcut"`, `"start_menu"`, `"autostart"`, and `"voice"` (`"installed"`, `"removed"`, or `"skipped"`).

**Limits:**
- `--shortcut` and `--autostart` work on both Windows (Desktop, Start Menu, and minimized Startup shortcuts) and Linux (`~/.local/share/applications`, Desktop entry, and `~/.config/autostart`, launching `osminiai-desktop` when installed).
- `--voice` downloads and verifies Kokoro-82M (`models/kokoro/`) and the matching ONNX Runtime library on Windows x64 and Linux (x86_64 and ARM64). On Linux, Mini plays synthesized audio via `aplay` (working over PulseAudio, PipeWire, and ALSA) and falls back to system speech (`espeak-ng`, `espeak`, or `spd-say`) if local synthesis is unavailable. On other Unix platforms, set `OSMINIAI_ORT_DYLIB` first; otherwise `"voice":"skipped"`.
- `--uninstall` requires `--yes` and conflicts with `--voice`, `--autostart`, and `--shortcut`.

**When NOT to use:** Do not use `osminiai setup --uninstall` expecting full binary removal; it removes shortcuts and Windows user `PATH` entries, whereas `install.sh --uninstall` / `install.ps1 -Uninstall` removes the installed program.

## Connect and disconnect MCP agents (`osminiai connect`, `osminiai disconnect`)

**When to use:** Register or remove `osminiai mcp` in supported AI coding clients (`claude`, `codex`, `gemini`, `opencode`, `cursor`, `vscode`, `claude-desktop`), optionally managing marked usage instructions (`--instructions`).

**Example:**

```sh
osminiai connect --list --yes --json
osminiai connect --all --instructions --dry-run --yes --json
osminiai connect --all --instructions --yes --json
osminiai disconnect claude --project --instructions --yes --json
```

**Returns:**
- `--list`: JSON array (or text lines) showing `agent`, `detected`, `connected`, `method` (`"cli"` or `"file"`), `config` path, and `error`.
- `connect` / `disconnect`: `{"ok":true,"message":"..."}` (with `--json`), creating a timestamped `.osminiai-backup-*` before editing existing files.

**Limits:**
- `--project` edits the current working directory instead of user-level config and supports only `claude` (`.mcp.json`, `CLAUDE.md`), `cursor` (`.cursor/mcp.json`), `vscode` (`.vscode/mcp.json`), and `gemini` (`.gemini/settings.json`, `GEMINI.md`).
- `--binary PATH` registers a custom executable path.
- Existing comments and other MCP servers in JSONC (`opencode`, `vscode`, etc.) and TOML (`codex`) are preserved; if an agent's own CLI drops comments or entries, OSminiAI reverts to its minimal edit.
- Clients must be restarted to load new MCP entries.
- `connect` registers `osminiai mcp` without pinning a home. For a fixed home, manually configure the client to run `osminiai --home /absolute/path mcp`, or make sure it inherits `OSMINIAI_HOME`.

**When NOT to use:** Do not pass `--all` when you want `--project` scope (they conflict). Do not edit live agent configs without `--dry-run` first if you need to inspect changes.

## Environment diagnostics (`osminiai doctor`)

**When to use:** Check writable home, `PATH`, Windows VC++ runtime, Team reachability, voice readiness, hardware GPU detection, bundled OSminiBrowser, and Linux CPU renderer readiness (SwiftShader vs VROOOM).

**Example:**

```sh
osminiai doctor --json
```

**Returns:** Exits `0` if all required checks pass, `1` if any required check fails (`path`, `home`, or Windows `vc_runtime`). JSON contains `version`, `ok`, `checks` (array of `{name, ok, detail, fix}`), `graphics` (`os`, `arch`, `hardware_gpu_detected`, `hardware_gpu_evidence`, `bundled_browser`, `cpu_renderers`, `configured_cpu_renderer`, `default_cpu_renderer`, `recommended_cpu_renderer`, `hint`), and `wifi_firewall_warning`.

**Limits:** Optional checks (`team`, `voice`, Windows `user_path`) do not cause a nonzero exit when false. An invalid `OSMINIAI_CPU_RENDERER` value fails the command.

**When NOT to use:** Do not rely on `doctor` to test Team authentication or specific bot routes; use `osminiai team status` or `osminiai team route` ([agent-team.md](agent-team.md)).

## Updates and rollback (`osminiai update`)

**When to use:** Check GitHub releases for a newer version, install a verified update, toggle CLI background updates (`--auto`), or restore the previous version (`--rollback`).

**Example:**

```sh
osminiai update --check --yes --json
osminiai update --yes --json
osminiai update --auto status --yes --json
osminiai update --auto on --yes --json
osminiai update --rollback --yes --json
```

**Returns:**
- `--check` / install with `--json`: `{"ok":true,"status":{"phase":"...","current_version":"...","latest_version":...,"update_available":...,"auto_update":...,"message":"...","download_url":"...","error":null}}`.
- `--auto on|off|status --json`: `{"ok":true,"enabled":true|false}`.
- `--rollback --json`: `{"ok":true}`.

**Limits:**
- CLI background auto-updates (`--auto on|off|status`) default **off**, store state in `update-state.json` under `<install-root>` (or `$XDG_CONFIG_HOME/osminiai/updates/<exe-hash>`), check at most once every 24h in a background worker, verify SHA-256 against `SHA256SUMS.txt` (512 MiB archive limit), health-check `--version`, and roll back if launch fails. On graphical Linux desktops, updating from v1.9.17 automatically delivers `osminiai-desktop` alongside `osminiai`, and startup refreshes unmodified older shipped Free AI Stack and skill files while keeping user-edited files intact.
- Set `OSMINIAI_NO_UPDATE=1` (or pass `--no-update-check` for `ui`) to suppress startup update checks. Dashboard startup checks use `<home>/update.json` separately.
- Close other running OSminiAI processes before `--rollback` or installing over locked Windows files. If no previous release is retained, re-run the installer with `OSMINIAI_VERSION`.

**When NOT to use:** Do not run `update --auto` in the same call as `--check` or `--rollback` (they conflict).

## Usage log (`osminiai usage`)

**When to use:** Keep an opt-in local JSONL record of CLI commands, timings, failures, manual task logs, and improvement ideas under `<dir>/<bot>/YYYY-MM-DD.jsonl`.

**Example:**

```sh
osminiai usage on --bot builder --yes --json
osminiai usage status --json
osminiai usage log --task compile --status ok --duration-ms 850 --retries 1
osminiai usage idea "Cache build inputs"
osminiai usage summary --bot builder --since 2026-01-01 --json
osminiai usage off --yes --json
```

**Returns:**
- `on` / `off`: `{"ok":true,"enabled":true|false}`.
- `status`: `{"enabled":...,"source":"default|usage-log.json|OSMINIAI_USAGE_LOG","bot":"...","dir":"...","file":"..."}`.
- `summary --json`: `{"overall":{...},"bots":{...},"malformed":N}` with `total`, `failures`, `retries`, `timings`, `commands`, `ideas`, and `workarounds`.

**Limits:** Disabled by default; nothing is uploaded (Team posts share only today's `date`, `commands`, `failures`, `duration_ms` totals). `log` and `idea` are silently ignored when disabled. Failed `adapters run` entries add a redacted single-line `error` up to 800 chars; manual fields are redacted and capped at 2,000 chars. `OSMINIAI_USAGE_LOG=1|0`, `OSMINIAI_BOT`, and `OSMINIAI_USAGE_DIR` override settings. Turning logging off keeps existing files.

**When NOT to use:** Never pass raw secrets in `--task`, `--note`, `--workaround`, `--idea`, or `--bot`.

## Running the dashboard, MCP, HTTP daemon, and built-in guide (`osminiai`, `osminiai ui`, `osminiai mcp`, `osminiai serve`, `osminiai guide`)

**When to use:**
- `osminiai ui` (or bare `osminiai`): start the visual dashboard (default `127.0.0.1:7777`, falls back across next 100 ports if busy) and warm browser pool. For headless background use: `osminiai ui --no-open --no-mini --no-update-check`.
- `osminiai mcp`: run the stdio JSON-RPC 2.0 MCP server (plus workspace resources osminiai://workspace/... and prompts).
- `osminiai serve`: run the headless REST/JSON-RPC + HTTP MCP daemon (`--bind 127.0.0.1:7420`, optional `--open`, `--idle-timeout-secs`).
- `osminiai guide`: print the full versioned Markdown (`--format md`) or JSON (`--format json`) command, MCP tool, and adapter reference, or read MCP resource `osminiai://guide` / prompt `osminiai_guide`.

**Example:**

```sh
osminiai ui --no-open --no-mini --no-update-check
osminiai serve --bind 127.0.0.1:7420 --idle-timeout-secs 300
osminiai guide --format json
```

**Returns:** `ui` prints `OSminiAI dashboard: http://127.0.0.1:<port>/ui` and writes `<OSMINIAI_USER_DIR>/desktop.json` and `<home>/desktop.json` until exit. `serve` serves `/health`, `POST /mcp`, `POST /rpc`, `/v1/*`, and `/ui`. `mcp` communicates line-delimited JSON-RPC over stdin/stdout.

**Limits:** Keep `--bind` on `127.0.0.1` unless you intend network access. On Windows, running `osminiai` with no arguments hands off to `OSminiAI-Desktop.exe` if present beside it. On Linux x86_64 and ARM64, the release includes `osminiai-desktop` for the native dashboard window, floating Mini companion with speech bubble, and system tray menu (falling back cleanly to headless/browser mode when no graphical display is running). Global flags (`--home`, `--memory-only`, `--session`, `--mount-ro`, `--no-mini`, `--no-update-check`) apply across commands.

**When NOT to use:** Do not bind `osminiai ui` or `osminiai serve` to `0.0.0.0` on an untrusted network. Do not expect `osminiai mcp` in another working directory to see the desktop app's home unless `--home` or `OSMINIAI_HOME` matches.

Back to [the agent guide](agents.md).
