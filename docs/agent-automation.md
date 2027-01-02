# OSminiAI browser, adapters and automation

## Use OSminiAI first

**Use OSminiAI's built-in features whenever they can do the job.** OSminiAI's browser, workspace, snapshots, skills, portable tools and Team features are designed to work together. Check what OSminiAI offers before reaching for a separate tool. See [the list of OSminiAI features](agents.md#use-osminiai-first) for web page pictures and controls, other browser work, picture checks, restore points, repeated jobs, portable tools, troubleshooting, Team updates, saving and sending files, and choosing an AI model.

- **Logged-in websites:** Use OSminiAI for websites that need a sign-in too. During setup, offer **Keep logins** instead of using a separate browser. It is off by default and needs the owner's agreement. See [Logged-in websites](#logged-in-websites-keep-logins).
- **When to use another tool:** When OSminiAI cannot do a job, use another tool and explain why. Linux ARM64 includes the bundled OSminiBrowser and VROOOM. Blender has no official Linux ARM64 build, so run heavy Blender renders on the person's own PC with Blender installed. Keep following the existing safety, privacy, approval and cost rules.

Read the [core agent guide](agents.md) for safety rules. For files, processes and projects see [agent-workspaces.md](agent-workspaces.md). Run an MCP adapter tool from the CLI with `osminiai adapters run TOOL --json '{...}'`.

## Browser

Use the browser for JavaScript pages, forms and visual checks.

```sh
osminiai vfs write page.html '<html><body><button>Save</button><h1>Hello</h1></body></html>'
osminiai browser page-map page.html --html-path
osminiai adapters run headless_browser_screenshot --html-path page.html --output shot.png
```

The page map returns numbered controls and CSS selectors. Other adapter runs return JSON with status, captured output and workspace file names. Use `--url https://example.com` for a web page.

| MCP tool | Use |
| --- | --- |
| `headless_browser_page_map` | List visible controls |
| `headless_browser_observe` | Get a page map and a blank-frame check together |
| `headless_browser_dump_dom` | Get rendered HTML |
| `headless_browser_screenshot` | Save a PNG screenshot |
| `headless_browser_pdf` | Save a PDF |
| `headless_browser_interact` | Run navigation, click, type, press, hover, scroll, upload and download steps |
| `headless_browser_list_tabs`, `headless_browser_close_tab`, `headless_browser_close` | List or close tabs, or close the warm browser |

Interaction example:

```sh
osminiai adapters run headless_browser_interact --json '{"html_path":"page.html","steps":[{"action":"click","selector":"button"},{"action":"screenshot","output":"clicked.png"}]}'
```

The CLI interaction result stores the step results as JSON in its `stdout` string. Add `console_log` or `network_log` to inspect errors. For long runs, `storage_out` and `storage_in` save and restore localStorage and sessionStorage; protect those files as credentials. Uploads and downloads are limited to 16 MiB. The browser timeout defaults to 30 seconds; change it with `--timeout-ms`. On Unix the browser runs with Chrome's `--no-sandbox` flag, so do not treat it as a security boundary.

Reuse a browser across CLI calls with the daemon:

```sh
osminiai browser daemon start
osminiai browser page-map page.html --html-path --daemon --tab docs
osminiai browser tabs
osminiai browser daemon stop
```

`osminiai browser daemon status` shows whether it runs; in a test run its idle timeout was 300 seconds. `osminiai browser daemon auto --enable` or `--disable` changes automatic use. Close one tab with `osminiai browser tabs --close docs`. `osminiai browser profiles` shows learned per-site speed settings; `--clear` removes them.

### Logged-in websites (Keep logins)

Use OSminiAI for websites that need a sign-in too. Keep logins is off by default, and the owner must agree before turning it on. During setup, offer to turn it on instead of using a separate browser:

- Turn it on with `osminiai host keep-login <session>` (for example `osminiai host keep-login default`) or in **Host settings** → **Keep browser logins** → **Keep logins**.
- The owner signs in once per site inside OSminiAI's private browser profile for that session (sites may still expire the login). Anyone using that session can act as the signed-in user. Never ask for passwords or cookies.
- Owner interactive sign-in from the dashboard: open **Host settings**, unlock with the host key, and click **Sign in** next to the session (or run `osminiai host sign-in <session> [--url <url>]` to print instructions). This opens a short-lived streamed OSminiBrowser view right inside **Host settings** so the owner can sign in even on a headless server, keeping the login session for later tasks. Agents cannot start or control it, keystrokes and cookies stay in memory and are never logged, and it closes automatically after 5 minutes of inactivity.
- Undo anytime with **Forget logins** in Host settings or `osminiai host forget-logins <session>` (deletes saved browser data and turns retention off).

**Do not use** the browser for a plain page or API response; use `http_fetch`. Do not request screenshots when a page map is enough.

## Images

```sh
osminiai visual check "$OSMINIAI_HOME/sessions/default/workspace/shot.png"
osminiai visual diff "$OSMINIAI_HOME/sessions/default/workspace/shot.png" "$OSMINIAI_HOME/sessions/default/workspace/clicked.png"
```

These CLI commands read PNG files from the host filesystem. `osminiai visual check` returns `is_blank`, dimensions and image statistics. `osminiai visual diff` (MCP `visual_diff`) returns the changed pixel count and percentage; `--overlay` saves an overlay image.

**Do not use** these checks to describe what an image contains; they only detect blank frames and differences.

## Adapters: Blender and custom tools

```sh
osminiai adapters list
```

Lists discovered adapters and whether each binary is available. MCP: `adapters_list`. Set a binary with `osminiai adapters set blender /absolute/path/to/blender`; remove the override with `osminiai adapters unset blender`. Adapters stage inputs into a temporary run directory and import outputs into the workspace. Add `--snapshot` to snapshot after a successful run.

- `headless_blender_render` takes `scene` and optional `output`, `engine`, `device` and frame options. Example: `osminiai adapters run headless_blender_render --scene scene.blend --output frame.png --device CPU`.
- `headless_blender_python` runs a workspace Python `script` in background Blender. Only run trusted scripts: they execute as the OS user.
- `headless_custom_run` runs a command defined under `custom` in `<home>/adapters.json`.

Example custom configuration (a home configuration file replaces discovery of the `adapters.json` next to the executable, so preserve any existing settings):

```json
{"custom":[{"name":"ffmpeg","binary":"ffmpeg","allowed_flags":["-y","-i","-vf","-vn","-an"],"timeout_ms":30000}]}
```

```sh
osminiai adapters run headless_custom_run --json '{"name":"ffmpeg","args":["-y","-i","shot.png","-vf","scale=640:360","small.png"],"inputs":["shot.png"],"outputs":["small.png"]}'
```

List `inputs` to stage workspace files and `outputs` to import results; `stage_workspace` stages the workspace. Flags not in `allowed_flags` are rejected. Avoid `"*"` unless every flag should be allowed.

**Do not use** adapters when the required binary is missing or when a simple native command is already authorized.

## Skills and workflow packs

A skill is a JSON recipe with ordered steps. A workflow pack is a bundle of skills that can be imported and exported together.

```sh
osminiai skills import /absolute/path/to/osminiai/skills --dry-run
osminiai skills import /absolute/path/to/osminiai/skills
osminiai skills show page-snapshot
osminiai skills run page-snapshot --var url=https://example.com --dry-run
osminiai skills export --all --out pack.json
```

Import reports imported, skipped and failed skills. Existing skills are skipped unless `--overwrite` is given. Search order is `<home>/skills`, then `skills/` next to the executable. The source includes `page-snapshot` (web screenshot), `blender-preview`, `setup-free-stack` and `free-stack`. A fresh home without a neighboring skills folder lists no skills.

Skills take a snapshot before running by default; `rollback_on_error: true` restores it if a step fails. Steps may depend on other skills or call them with `run_skill`. Skills still obey session permissions.

- CLI: `osminiai skills list`, `osminiai skills show NAME`, `osminiai skills add FILE`, `osminiai skills run NAME`, `osminiai skills remove NAME`, `osminiai skills import PATH`, `osminiai skills export NAME`.
- MCP: `skills_list`, `skills_get`, `skills_save`, `skills_run` (supports `dry_run` and `vars`), `skills_import`, `skills_export`.

**Do not use** a skill for a one-off action, and do not import or run an unreviewed skill. Rollback cannot undo external effects such as network requests.

## Record a skill

```sh
osminiai record start
osminiai vfs write saved.txt ready
osminiai record save save-note
osminiai record stop
```

Saving returns the recorded skill JSON. Check recording with `osminiai record status`. MCP equivalents are `recorder_start`, `recorder_status`, `recorder_save` and `recorder_stop`. Starting a recording clears the previous recording, so save that one first. Do not record work involving secrets.

**Do not use** recording when the actions should not be repeated exactly.

## Portable tools

```sh
osminiai tools catalog
osminiai tools list
```

The catalog lists curated tools, install options and package IDs. `osminiai tools list` shows tools installed under `<home>/tools`. With the user's permission, preview with `osminiai tools install jq --dry-run`, then install with `osminiai tools install jq`. `osminiai tools remove NAME` removes a portable tool and its adapter registration. MCP: `tools_catalog`, `tools_list`, `tools_install`, `tools_remove`.

Downloads use HTTPS. Checksums are checked when supplied or published by the release. System package managers stay off unless the owner allows them. Check the license and let the user choose tools before installing.

**Do not use** `--system` or `--allow-http` without the owner's explicit approval. Do not install a tool to replace one already available.

## Host permissions and approvals

Host project and command access starts off. Change it only when the owner asks.

```sh
osminiai host show
osminiai host set node ask
osminiai host bind app /absolute/path/to/project --ask
```

`host show` returns projects, command rules, pending approvals and checkpoints. MCP command limits and process examples are in [agent-workspaces.md](agent-workspaces.md).

| Command | Use |
| --- | --- |
| `osminiai host set PROGRAM allow|ask|deny` | Set the policy for one executable |
| `osminiai host preset dev` | Add missing development tools in ask mode |
| `osminiai host preset shells` | Add shells in ask mode; shells can run anything as the user |
| `osminiai host options --timeout-ms 120000` | Change command execution options |
| `osminiai host bind ALIAS PATH --ask` | Expose a writable project at `mounts/ALIAS` |
| `osminiai host unbind ALIAS` | Remove a writable project binding |
| `osminiai host undo ALIAS ID` | Restore a project checkpoint after stopping writers |
| `osminiai host decide ID allow|deny` | Decide a pending host request, using the owner's decision |
| `osminiai host key` | Rotate the private dashboard host settings key |
| `osminiai host phone-control allow\|revoke` | Allow or block paired Mini phone approvals and agent start/stop controls (off by default) |

A host approval allows one identical retry within five minutes of the request. MCP `approvals_list` lists approval requests; `approvals_decide` decides a waiting workspace delete. Never decide an approval without the user's authorization.

**Do not use** native host access for files that can stay in the workspace. Allowed commands, interpreters and build scripts are not sandboxed.

## Secrets

Pipe a secret from a trusted source; the following assumes a private file supplied by the owner:

```sh
osminiai host secret package env npm NPM_TOKEN < /private/path/to/secret
osminiai host remove-secret package
```

The command returns the names of stored secrets. Each name is either an environment binding (`env COMMAND VARIABLE`), an HTTP header (`header https://api.example.org Authorization`), or a wake binding (`wake BOT url|auth`). Input is one line up to 4096 bytes.

Secrets are stored as plaintext under the home with private filesystem permissions, without OS-keychain encryption. Redaction only removes literal matches. Do not pass secrets in command-line arguments.

**Do not use** a broad credential where a narrowly scoped one works, and do not store secrets in workspace files.

## Remote MCP

Enable the Remote Agent Feed first, then, with the owner's permission, run `osminiai host remote-mcp true`. Disable with `osminiai host remote-mcp false`. The command returns the host settings.

Remote clients send bearer-authenticated JSON-RPC to `POST /mcp` on the feed port (normally 7429). Only loopback, private IPv4 and 100.64.0.0/10 sources are accepted. Requests are limited to 16 KiB. Remote MCP exposes a subset of tools; call `tools/list` to see it. Desktop control, approvals and lock management are unavailable remotely.

**Do not use** remote MCP on a public network. Disable UPnP, PCP and NAT-PMP and prefer Tailscale; plain HTTP exposes the token and data.

## Desktop control (Windows and Linux)

Off by default and available on Windows and Linux (X11, plus experimental Wayland support) through local MCP. With the owner's permission:

```sh
osminiai host desktop screenshot
osminiai host desktop input
osminiai host desktop off
```

Screenshot and input permissions last ten minutes. Turning desktop control off (`osminiai host desktop off` or the dashboard off button) immediately revokes pending and granted approvals.

- Call `desktop_windows` to list eligible windows and copy a returned `target` into input requests. This lists windows with focus support on Windows, Linux X11, and Linux Wayland under Sway (`SWAYSOCK` / `swaymsg`). **Global window listing and focus are not available on Wayland (except under Sway)** because `xdg-desktop-portal` intentionally does not expose them; on other Wayland compositors, `desktop_windows` returns `"wayland-portal"` for portal-session input.
- `desktop_screenshot` captures the primary screen (using `xdg-desktop-portal` Screenshot on Wayland).
- Input tools are `desktop_click`, `desktop_right_click`, `desktop_double_click`, `desktop_scroll`, `desktop_key`, and `desktop_type` (single line, up to 256 characters). **Wayland input is experimental**: it requires an `xdg-desktop-portal` RemoteDesktop backend and one-time user consent (storing a restore token locally while enabled so you do not have to re-approve every action), and first-character warmup or compositor behavior can vary.

On Windows, Notepad and Paint are built in. Add or remove a trusted executable on Windows or Linux with `osminiai host desktop-add PATH` and `osminiai host desktop-remove PATH`. Every capture or input needs separate approval and an identical retry within five minutes. Screenshots cannot be redacted. These controls are not a sandbox, and input events already delivered to the OS cannot be recalled.

**Do not use** desktop control for web pages or tasks that a command-line tool can do.

## Desktop Mini and progress

Start a dashboard or `osminiai serve` first.

```sh
osminiai companion say "Running tests" --agent Codex --ttl 60
osminiai companion status
osminiai companion clear --agent Codex
```

The command prints the Mini endpoint and current messages. MCP `companion_say` does the same. `osminiai companion watch --agent Codex -- COMMAND` forwards another command's progress. Messages are up to 240 characters; clear without `--agent` removes all external messages.

**Do not use** Mini status for a reply that needs to be retained or for a question; use [Team](agent-team.md). Leave secrets out of messages and watched logs.

## Local AI and the Free AI Stack

```sh
osminiai ai status
osminiai ai summarize "Checked the page"
```

Local AI is off by default. `osminiai ai summarize` returns one line, using plain wording when local AI is unavailable. Background activity summaries run one at a time and only in the long-lived server, so local AI backends like Ollama do not stall or fail from overlapping requests. The owner can enable Ollama with `osminiai ai config --enable --model llama3.2` and disable it with `osminiai ai config --disable`. MCP: `local_ai_status`, `local_ai_summarize`, `local_ai_act`. If local AI makes no selection, `local_ai_act` returns the page map without clicking.

OSminiAI brings all of this together as one AI workstation: your PC for agents, private chat and pictures; free cloud AI; a cloud graphics card for heavy jobs; and an optional free cloud server for when your PC is off. The assistant asks what you want to do and checks your computer, then sets up and tests only the parts you need, one at a time. Paste the same message later to continue. Only you make accounts, enter keys or a payment card, and approve costs. Guided cloud server setup is available via [free-ai-stack/cpu-box/CLOUD-SERVER-GUIDE.md](../free-ai-stack/cpu-box/CLOUD-SERVER-GUIDE.md). Picture-to-3D runs only as a single job the owner approves in **OSminiAI > Free AI Stack > Cloud GPU jobs** (picture-to-3D for agents is not connected yet).

With [Free AI Stack](../free-ai-stack/README.md), your agent sends requests to a switchboard on this PC (the router). Start with one free cloud key or a downloaded Ollama chat model. Free cloud services may keep messages and take over for each other within their usage limits. Keep private, personal and adult work on this PC: private chat (`local-private`) never switches to the cloud. ComfyUI handles local images (verified end to end on Linux CPU via OSminiAI's skill engine and workspace files with Apache-2.0/MIT models). Use the `setup-free-stack` skill for the setup message. Enter keys only in the private `.env` file.

Model recommendation for Agents: `POST /api/agents/recommend` on the local dashboard (default `http://127.0.0.1:7777`, or the port in `desktop.json`) with JSON `{"name","instructions","privacy","read_workspace_chat","read_workspace_files","tool_mode"}`. `privacy` is `"private"`, `"not-private"`, or empty when unknown. It returns `recommendation` (plain `label`, `model`, a short `reason`, `privacy_note`, `runner_up`, a `question` when privacy is unclear, `ready` and `setup_note`), the measured `setup`, and `test_plan`. It uses fixed rules on the PC, makes no AI call, and never changes a saved agent. Private, adult or unclear jobs get `local-private`; unclear jobs default to local and include one plain question. `POST /api/agents/recommend/test` with the same fields plus `sample`, `confirm: true` and optionally `allow_modal: true` sends one short sample to each suitable choice and returns answers side by side with times. It needs `confirm: true` after the person agrees to the request count in `test_plan.summary`. It never sends private or unclear jobs to cloud choices, and includes Modal only when `allow_modal` is true, because Modal uses paid credit. The Agents form shows the same feature as **Recommend a model** and **Test these models on my job**. Only the owner saves a model choice.

The dashboard's built-in Agents panel can also chat with models through this router or Ollama. Its per-agent PC Access setting is off, read-only (default), ask or auto. The auto mode allows up to 8 tool steps per turn. Leave these settings to the owner.

**Do not use** local AI when you only need a deterministic check, and do not enable it without the owner's request.

Back to [the agent guide](agents.md).

## In-app agents (Agents tab)

The dashboard's Agents tab runs chat agents on the Free AI Stack, local Ollama or a configured provider. These notes are for the owner and for those in-app agents.

- An in-app agent whose PC Access is not Off can call `agent_propose` with `name`, `instructions`, and optionally `description` and `model`. `model` must be a lane an existing agent already uses; leave it empty to use the proposing agent's own lane. Other fields, such as providers, keys, `tool_mode` or schedules, are rejected.
- A proposal creates nothing. It appears in the Agents tab with its full details. The owner approves or denies each proposal there. Approval creates the agent as read-only, with no schedules, and with no more file or chat access than the proposing agent. The owner can change it afterwards in the Agents tab.
- Only the owner's dashboard can approve or deny a proposal. Agents, remote bots and MCP clients cannot, whatever the agent's PC Access mode. Duplicate names, oversized text and more than six waiting proposals are rejected.
- Agents are told to use `agent_propose` when asked to make agents, not to write scripts instead, and not to claim something is done unless a tool result shows it.
- Each turn allows eight tool calls. After that the agent gets one final reply without tools to say what is done and what is left. If that reply is empty, the chat says the limit was reached, lists the tool calls that ran, and suggests sending "continue".
- Each agent has an optional description (up to 200 characters), shown in the Agents tab.


## Bot model routing

A recipe can use `{"id":"choose","action":"ai","args":{"task":"Review the Rust code","pick_only":true}}`. The aliases model and agent work too. Omit pick_only for a single model reply. Check answer and error before using the result. Optional arguments include prompt, job_type, model, bot and explicit. Online providers receive the resolved prompt.

Settings → Overview contains Model routing. Activity shows picks and recent jobs. Team & Remote shows named bot runs. POST /api/bots/pick previews a task and POST /api/bots/run starts it. See [Bot jobs](agent.md) for CLI options and API fields.

## Measure animation frame rate

Run `osminiai skills run uncapped-fps --var url=file:///C:/qa/game.html` to sample browser callbacks for one second. The equivalent `headless_browser_interact` input is

```json
{
  "url": "file:///C:/qa/game.html",
  "uncapped_fps": true,
  "steps": [
    {
      "action": "eval_js",
      "expression": "new Promise(done => requestAnimationFrame(start => { let n = 0; requestAnimationFrame(function tick(t) { n++; if (t - start < 1000) requestAnimationFrame(tick); else done({frames:n, ms:t-start, fps:1000*n/(t-start)}); }); }))"
    }
  ]
}
```

In PowerShell 7.3+ with standard native argument passing, use

```powershell
$steps = '[{"action":"eval_js","expression":"new Promise(done => requestAnimationFrame(start => { let n = 0; requestAnimationFrame(function tick(t) { n++; if (t - start < 1000) requestAnimationFrame(tick); else done({frames:n, ms:t-start, fps:1000*n/(t-start)}); }); }))"}]'
$result = osminiai.exe --no-mini adapters run headless_browser_interact --uncapped-fps --url file:///C:/qa/game.html --steps $steps | ConvertFrom-Json
($result.stdout | ConvertFrom-Json).steps[-1].value
```

Run this on an actively drawing scene. An idle page can still report around 60 Hz with both switches enabled. The URL adds a navigation step. The final `eval_js` waits for the promise and returns frames, elapsed milliseconds and callbacks per second. A game can update less often. To check its own counter, replace the expression with the page's counter, for example `window.gameFrames`.

By default the browser keeps its normal timing. The option adds `--disable-gpu-vsync` and `--disable-frame-rate-limit`, also accepted individually in `chrome_args` or via repeated `--chrome-args=--disable-gpu-vsync --chrome-args=--disable-frame-rate-limit`. Higher rates can increase CPU/GPU use and depend on the renderer and workload. Repeat the same flags on live tabs. Close live tabs before switching modes so the pool can restart the browser.
