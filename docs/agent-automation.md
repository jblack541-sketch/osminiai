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
- Owner interactive sign-in from the dashboard or CLI: `osminiai host sign-in <session> <url>` (opens a short-lived streamed browser session for the owner to sign in directly; agents cannot start or control it).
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

## Windows desktop control

Off by default and available only on Windows through local MCP. With the owner's permission: