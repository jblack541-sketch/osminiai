# OSminiAI

[![License: AGPL-3.0 / Commercial](https://img.shields.io/badge/license-AGPL--3.0%20%2F%20Commercial-blue.svg)](COMMERCIAL-LICENSE.md)
[![Website: osminiai.org](https://img.shields.io/badge/website-osminiai.org-6f42c1.svg)](https://osminiai.org)
[![Rust 1.86+](https://img.shields.io/badge/rust-1.86%2B-orange.svg)](https://www.rust-lang.org)
[![Windows & Linux](https://img.shields.io/badge/platform-Windows%20%7C%20Linux-lightgrey.svg)](https://github.com/jblack541-sketch/osminiai/releases/latest)

## What is OSminiAI?

OSminiAI is a tiny, safe workspace for running AI assistants on Windows or Linux. It starts in a split second, gives each assistant its own private folder, and lets you undo a mistake by restoring a saved snapshot. It can also use tools like Chrome or Blender in the background, without installing Docker or a virtual machine.

It is one small program (a single `osminiai` binary, written in Rust) that you download and run on your own computer. No account is needed.

**Download OSminiAI v1.8.4:** [Linux x86_64](https://github.com/jblack541-sketch/osminiai/releases/download/v1.8.4/osminiai-v1.8.4-linux-x86_64.tar.gz) · [Windows x86_64](https://github.com/jblack541-sketch/osminiai/releases/download/v1.8.4/osminiai-v1.8.4-win64.zip) · [SHA256SUMS.txt](https://github.com/jblack541-sketch/osminiai/releases/download/v1.8.4/SHA256SUMS.txt) · [all releases](https://github.com/jblack541-sketch/osminiai/releases) · [osminiai.org](https://osminiai.org/#download)

## What's new in v1.8.4

- **Remote Agent Feed over Tailscale, LAN or the internet.** Under **Connect Any Agent**, the opt-in **Remote Agent Feed (Tailscale / LAN)** opens a separate listener (default port 7429) that only serves companion status reads, reports and clears, and requires a Bearer token. It is off by default.
- **Auto Port Forward.** An opt-in toggle asks your router to forward the remote feed port. It tries UPnP, then PCP, then NAT-PMP, renews the mapping before it expires, and removes it when turned off or on shutdown. The dashboard reports which method worked, or a clear combined error. The public connection uses plain HTTP, so prefer Tailscale for encrypted traffic.
- **Install Tailscale button.** When Tailscale is not detected, the Remote Agent Feed card shows an **Install Tailscale** link and the `winget install Tailscale.Tailscale` command.
- **`osminiai companion watch`.** A zero-token watcher forwards what a coding agent is doing or thinking to the mini agent girl, with no LLM calls. It reads stdin, follows a file, or wraps a command (`-- <cmd...>`) and passes its output through unchanged. It understands Codex `--json` output, Claude and opencode stream-json, and plain text. By default it posts at most once every 12 seconds, only when the step meaningfully changes, and drops near-duplicates. Use `--every SECS` (minimum 5) or `OSMINIAI_WATCH_EVERY` to change the gap.
- **Smoother Mini talking and automatic CLI summaries.** The separate head bounce while talking is removed and the mouth animation is smaller and stays on her smile line. **Connect Any Agent** is a clear button. Real `osminiai` CLI commands automatically tell Mini what they are doing in plain English, and agents can pass a `thinking` or `summary` field.

## What's new in v1.8.3

- **Any local agent can talk through the mini agent girl.** Any script, command-line tool or AI agent running on your computer can send a short status message to the Desktop Mini, with no token needed. Use `osminiai companion say "Running tests" --agent Codex --state working`, `osminiai companion status` and `osminiai companion clear`, or send JSON to the localhost-only `POST /api/companion/status` (and `DELETE /api/companion/status` to clear). `--state` can be `working`, `done`, `error` or `idle`, and `--ttl` sets how long the message stays.
- **Automatic discovery.** OSminiAI-Desktop, `osminiai ui` and `osminiai serve` write their live address to `~/.osminiai/desktop.json` (and the workspace `.osminiai/desktop.json`) on startup and remove it on exit, so `companion say` finds the running mini agent girl without a port number.
- **MCP tool.** MCP clients get a `companion_say` tool with `message` and optional `agent`, `state` and `ttl_secs`.
- **Docs.** The dashboard's Desktop Mini section has a **Connect Any Agent** block with copy-paste examples, and the README has a new [Local agent status feed](#local-agent-status-feed) section.

## What's new in v1.8.2

- **Talking summary for the mini agent girl.** When Talking Summary is on (the default), her speech bubble shows a short plain-English summary of what the AI is doing or thinking, wrapped to up to 3 lines with a speech-bubble tail. While she is working, or for a few seconds after a new update, her mouth animates between closed, half-open and open with a slight bob. Turn it off to get the earlier plain status bubble and idle pose. The setting is saved in `companion.json`.
- **Talking Summary toggles.** A checkable **Talking Summary** item is in the system tray right-click menu and in the girl's own right-click menu, and the dashboard's Desktop Mini section has a **Talking Summary: On/Off** button.
- **System tray widget control on Windows.** Left-clicking the OSminiAI icon in the Windows system tray shows or hides the floating mini agent girl. The tray tooltip shows her live summary, and the tray icon stays available when she starts hidden or after Windows Explorer restarts.

## What's new in v1.8.1

- **Faster snapshots and undo.** Saving a snapshot and undoing back to one now use several CPU threads for reading and hashing files, writing snapshot data, and restoring files. On Windows, snapshots and undo were **1.6x-4.2x faster** than v1.8.0 (measured wall-clock time on a Windows 11 PC with 12 logical CPUs; 1.63x-4.16x across 500, 2,000 and 5,000-file workspaces). No new dependencies were added, and snapshots stay compatible with v1.8.0 in both directions. Undo also checks the saved data's SHA-256 and repairs a damaged copy when it can.
- **Optional VROOOM renderer on Linux.** Linux builds can use VROOOM, an Apache-2.0 CPU Vulkan renderer, instead of SwiftShader: `--cpu-renderer swiftshader|vrooom|auto`, a `cpu_renderer` value in JSON/MCP browser calls, or `OSMINIAI_CPU_RENDERER`. SwiftShader stays the default. If VROOOM is asked for but cannot run, OSminiAI falls back to SwiftShader automatically.
- **`osminiai doctor --json`.** A new check reports whether the machine has a hardware GPU, whether the bundled VROOOM renderer is installed and usable, and which CPU renderer it recommends, so you or an AI assistant can decide whether to switch.
- **Bundled `vrooom/` folder.** The Linux x86_64 tarball includes VROOOM in a `vrooom/` folder next to `osminibrowser/`, so nothing extra needs to be installed. The Windows zip is unchanged in this respect and does not include VROOOM.

Both downloads still include the bundled OSminiBrowser headless browser introduced in v1.8.0.

## What's new in v1.8.0

OSminiAI now ships with its own in-house headless browser, **OSminiBrowser**, bundled on both Windows x64 (in the Windows zip under `osminibrowser\headless_shell.exe`) and Linux x86_64 (in the Linux tarball under `osminibrowser/headless_shell`), and detected automatically — no config change needed. macOS is not a release target and still uses system Chrome/Chromium/Edge.

OSminiBrowser is based on Chromium and ships with Chromium's `LICENSE` file in `osminibrowser/`. These Windows results were verified on Dec 24, 2026, on a Windows PC with an RTX 3050 (OSminiAI 1.7.2, 4500 ms settle, GPU `--use-angle=d3d11`, 3-round rotated benchmark): OSminiBrowser is Chromium 162.0.8237.0 built with ThinLTO, win64 PGO and V8 builtins PGO, with unused services stripped. The runtime is 314.0 MB (79 files, 16 DLLs) and `headless_shell.exe` is 230.0 MB. Cold first-shot median was 22.76 s vs 23.93 s for installed Google Chrome (about 4.9% / 1.17 s faster); later-shot median was 13.66 s vs 13.79 s (about 0.9% / 0.13 s faster, a narrow edge); launch was 68 ms vs 269 ms (about 4x faster). Compared with stock Chromium `headless_shell` on Windows, it is about 25% faster cold and about 72% smaller on disk (314 MB vs 1,124 MB).

The Linux x86_64 tarball bundles the Linux OSminiBrowser runtime (Chromium 162.0.8239.0, ThinLTO, unused services stripped) at `osminibrowser/headless_shell`, with Chromium's `LICENSE` file. These Linux results were verified on Dec 25, 2026, on this Linux host against system Chrome 157, through OSminiAI, in 3 alternating rounds (18 shots, 0 errors; rebuilt RogueCard creator, 4500 ms settle): cold first-shot median 17.87 s vs 18.38 s; later-shot median 17.89 s vs 18.38 s; browser launch 90 ms vs 255 ms; runtime on disk 296.9 MB (67 files) vs 473.0 MB for system Chrome. That is about 0.5 s (about 3%) faster in measured wall-clock time on both cold and later shots, about 2.8x faster to launch, and about 37% smaller on disk. These Linux figures are separate from the Windows results above.

This release also raises the auto-updater archive size limit from 64 MiB to 512 MiB, so future bundled Windows releases (which are well over 64 MiB) can self-update.

## Key features

- **Starts in 1.81 ms**: cold start is about **107× faster** than starting a Docker container (`docker run --rm alpine true`, 193.62 ms).
- **Instant undo snapshots**: copy-on-write (CoW) snapshots save and restore a workspace quickly, up to 4.21× faster than copying the folder and 9.09× faster than Git when only a few files changed.
- **Safe sandbox**: each assistant gets its own private virtual folder, and small tools can run inside a Wasm/WASI sandbox with time and memory limits.
- **Policy-gated tool adapters**: OSminiAI can drive Chrome, Blender, or other command-line tools already installed on your computer, but only when you allow it.
- **Reusable skills**: save a multi-step recipe once, then run it from the CLI, dashboard, HTTP API, or an AI app. Skills can take a snapshot first and undo the work if a step fails.
- **Built-in MCP server**: connect AI apps such as Cursor or Claude Desktop over MCP (stdio or HTTP).
- **No Docker or VM needed**: runs directly on Windows and Linux.
- **Desktop Mini on Windows**: an animated companion floats on the desktop, shows live status, and can open the dashboard or quit OSminiAI.
- **Safe automatic updates**: when you open the dashboard, OSminiAI can check for a newer version, confirm the download with SHA-256, install it, and restart.
- **AI suite in v1.6.0**: compact page maps, picture checks, one-click skill recording, optional Mini approvals, and optional local Ollama help.
- **AI-Native Headless Speed Mode in v1.6.1**: `--ai-fast` keeps a cached browser profile, skips human-only page bloat, and can wait until the picture actually stops changing.
- **Auto-Detect and Live-Tab Speed Engine in v1.7.1**: OSminiAI learns the fastest browser settings per site, keeps named live tabs open between shots, waits for a stable frame with a fast in-page hash, and can keep a warm background browser daemon for plain CLI calls.

## Quick start

1. Download the v1.8.4 build for your computer from the links above and unpack it.
2. Open the visual dashboard:
   - **Windows:** double-click `OSminiAI-Desktop.exe` for a native desktop window with no console and no browser tab. If you double-click `osminiai.exe` and `OSminiAI-Desktop.exe` is beside it, OSminiAI opens that desktop window and exits. Desktop Mini still appears with a system tray icon.
   - **Linux:** run `./osminiai` with no extra words, or `osminiai ui`.
3. Developers and scripts can still use the command line. For a short self-check, run:

```bash
osminiai demo
```

On Windows PowerShell:

```powershell
.\osminiai.exe demo
```

4. To connect an AI app, start the MCP server with `osminiai mcp` (see [MCP](#mcp) below). Command-line tools such as `osminiai serve`, `osminiai vfs`, and `osminiai skills` stay available.

The v1.8.4 downloads are not digitally signed yet, so your computer may show a warning. You can check your download against `SHA256SUMS.txt`.

## Visual dashboard

OSminiAI includes a local web dashboard inside the same program. No extra app, Electron window, or internet connection is required.

On Windows, double-click `OSminiAI-Desktop.exe`. On Linux, run:

```bash
osminiai
```

You can also start the same dashboard with:

```bash
osminiai ui
```

That starts a small server on your computer (default `http://127.0.0.1:7777/ui`), prints the address, and opens the dashboard in your browser. Use `osminiai ui --no-open` if you want to open the page yourself. If port 7777 is busy, OSminiAI picks the next free port. `--help` and `--version` still print help or the version and exit.

On the dashboard you can:

- See whether the server is running and how many files, snapshots, and tools it has
- Click **Run Quick Demo** to watch files get created, saved, and undone
- Browse, edit, and delete workspace files
- Take a snapshot and roll back with one click
- Watch live activity as assistants write files, run tasks, and share memory
- See detected tools such as Chrome or Blender, and copy MCP setup snippets for Cursor and Claude Desktop
- Open **Skills**, fill in the inputs, and click **Run Skill** to watch a saved recipe run
- See the current version, turn **Auto-update** on or off, and click **Check / Install Update**
- Turn **Record as Skill** on, save the captured steps, allow or deny a waiting approval, and optionally turn on local AI

The dashboard stays on `127.0.0.1` unless you explicitly pass another `--bind` address. `osminiai serve --open` starts the usual headless daemon and also opens `/ui`.

## Desktop Mini (Windows)

When you start OSminiAI on Windows by double-clicking `OSminiAI-Desktop.exe`, or by running `osminiai ui`, an animated Desktop Mini companion appears above the taskbar. In the native desktop window, clicking Mini or choosing **Open Dashboard** focuses that window instead of opening a browser tab.

Mini stays gently animated while OSminiAI is ready: she breathes, her hair and arms sway a little, the glowing cube floats, and she blinks. When OSminiAI is busy with a request, skill, or job, the cube moves more and a small status bubble can show that she is working.

You can:

- **Drag** Mini anywhere on the desktop. OSminiAI remembers where you left her.
- **Click** Mini to focus the native `OSminiAI` desktop window, or to open the dashboard at `http://127.0.0.1:7777/ui` when you started the browser preview.
- **Right-click** Mini, or right-click the OSminiAI icon in the Windows system tray, to open a menu with live status, **Open Dashboard**, **Show Status Bubble** / **Hide Status Bubble**, **Hide Mini** / **Show Mini**, **Check for Updates**, **Auto-update**, and **Quit OSminiAI**.

The tray icon stays visible even if Mini is hidden, so you can bring her back or quit. **Quit OSminiAI** stops the local server, removes the tray icon, and closes Mini.

To start without Mini:

```powershell
.\osminiai.exe ui --no-mini
.\osminiai.exe --no-mini
```

You can also set `OSMINIAI_NO_MINI=1`. Headless commands such as `osminiai mcp`, `osminiai serve`, `osminiai demo`, `osminiai vfs`, `osminiai skills`, and `osminiai tools` never open Mini or a tray icon, so scripts and AI apps stay in the background.

On the dashboard, use **Hide Mini** / **Show Mini** and **Stop OSminiAI**. Those controls stay on this computer.

## Automatic updates

When you open the dashboard by double-clicking OSminiAI, or by running `osminiai` / `osminiai ui`, the program waits until the dashboard is up and then checks GitHub for a newer published release. The check uses a short timeout, so a missing internet connection does not slow startup.

If a newer version is found and **Auto-update** is on (the default), OSminiAI:

1. Downloads the matching file for your computer (`osminiai-vX.Y.Z-win64.zip` on Windows, `osminiai-vX.Y.Z-linux-x86_64.tar.gz` on Linux) and `SHA256SUMS.txt`
2. Checks that the download matches the SHA-256 fingerprint in `SHA256SUMS.txt`
3. Installs the new program in place
4. Restarts the dashboard on the new version

Mini’s status bubble and the dashboard show plain messages such as `Checking for updates...`, `Updating to vX.Y.Z...`, or `Update vX.Y.Z available!`.

If **Auto-update** is off, OSminiAI still tells you when a newer version is ready. Click **Update Now** on the dashboard, or run:

```bash
osminiai update
```

To see whether a newer version exists without installing it:

```bash
osminiai update --check
```

Turn automatic updates off from the dashboard **Auto-update** checkbox, or from Mini’s right-click menu. You can also skip the startup check for one launch:

```bash
osminiai --no-update-check
osminiai ui --no-update-check
```

Or set `OSMINIAI_NO_UPDATE=1`. Headless commands such as `osminiai mcp`, `osminiai demo`, `osminiai vfs`, `osminiai skills`, and `osminiai tools` never update themselves in the background. Use `osminiai update` when you want those copies refreshed.

If OSminiAI lives in a read-only folder, it will not crash. It will tell you to download the new version from the [releases page](https://github.com/jblack541-sketch/osminiai/releases/latest).

## Architecture

```
            CLI / MCP stdio / HTTP /ui dashboard
                           |
                     Kernel (sessions)
           +---------------+---------------+
           |               |               |
          VFS         Wasm/WASI        Native runner
       snapshots        fuel/timeout     allow/deny
           |               |               |
           +-------+-------+-------+-------+
                   |               |
              HTTP tools     Headless adapters
              domain policy   browser / Blender / custom CLI
                   |
            Memory + pub/sub + scheduler
```

- **Sessions** isolate agents. Each session has a capability set (`vfs_read`, `vfs_write`, `allow_exec`, `allow_wasm`, `allow_net`, `allow_snapshot`, `allow_memory`, `allow_adapters`).
- **VFS** stores files under `home/sessions/<id>/workspace`. Paths are sanitized, symlink escapes are rejected, and snapshots use copy-on-write content-addressed blobs, metadata-only manifests, and diff-based rollback.
- **Wasm/WASI** uses the `wasmi` interpreter with fuel, memory caps, and timeouts. WASI preview1 stdout/stderr are captured.
- **Native runner** executes allowlisted host commands with a stripped environment, timeouts, and output caps.
- **HTTP tools** fetch with a domain allow/block list and optional HTML-to-text extraction.
- **Scheduler** runs prioritized tasks with dependencies and cancellation.
- **Shared memory** is a namespaced KV store with tags, TTL, search, and a pub/sub bus. Persistence uses redb unless `--memory-only` is set.
- **Headless adapters** discover installed host binaries and run them in a scoped temp directory. Inputs are staged from the session VFS; outputs are imported back, with optional automatic snapshots.

Default data directory: `$OSMINIAI_HOME` or `./.osminiai`.

## Build from source

Rust 1.86 or newer is required.

### Linux

```bash
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
source "$HOME/.cargo/env"
git clone https://github.com/jblack541-sketch/osminiai.git
cd osminiai
cargo build --release
./target/release/osminiai demo
```

### Windows

Install Rust from [https://rustup.rs](https://rustup.rs), then in PowerShell:

```powershell
git clone https://github.com/jblack541-sketch/osminiai.git
cd osminiai
cargo build --release
.\target\release\osminiai.exe demo
```

The same CLI, MCP server, VFS, and adapter discovery paths are implemented for both platforms. Browser discovery looks for Chrome, Chromium, and Edge; Blender discovery looks for `blender` / `blender.exe` on `PATH` and in standard install locations.

## Release packages

```bash
scripts/package-release.sh
```

On Windows PowerShell:

```powershell
scripts/package-release.ps1
```

The Linux script writes `dist/releases/osminiai-v1.8.4-linux-x86_64.tar.gz` and, when `x86_64-w64-mingw32-gcc` plus the `x86_64-pc-windows-gnu` target are available, `dist/releases/osminiai-v1.8.4-win64.zip`. The Linux archive contains the `osminiai` binary. The Windows zip contains both `osminiai.exe` and `OSminiAI-Desktop.exe`. Each archive also contains `README.md`, `BENCHMARKS.md`, `LICENSE`, `COMMERCIAL-LICENSE.md`, a sample `adapters.json`, and the example `skills/` recipes. Checksums are written to `dist/releases/SHA256SUMS.txt` and copied to `releases/`. Tag builds are also packaged by `.github/workflows/release.yml`. When the `OSMINIBROWSER_RUNTIME_DIR` environment variable points at an existing OSminiBrowser runtime folder, the packaging scripts copy its contents into `osminibrowser/` inside the Linux tarball and the Windows zip (the PowerShell script always does this for the Windows zip; the bash script does it for both the Linux tarball and the Windows zip). If the variable is unset, packaging behaves as before.

The bash script can also bundle the VROOOM Vulkan CPU renderer into the **Linux tarball only**. Set `VROOOM_ICD_DIR` to a directory containing the prebuilt ICD `libvulkan_vrooom.stripped.so` (or `libvulkan_vrooom.so`) and optionally its `vrooom_icd.json` (its `api_version` is reused; the default is `1.4.369`). The script stages `vrooom/` next to the binary with `libvulkan_vrooom.so` (the stripped file, copied under that name), a freshly generated `vrooom_icd.json` whose `library_path` is the relative `"./libvulkan_vrooom.so"`, and `LICENSE-VROOOM.txt` (from `VROOOM_LICENSE_FILE`, or a `LICENSE` / `LICENSE.txt` / `LICENSE-VROOOM.txt` file found alongside the ICD; packaging fails if no license is found). VROOOM is Apache-2.0. Without `VROOOM_ICD_DIR`, the script prints a note and the tarball ships without VROOOM (SwiftShader stays the default). The Windows zip never includes VROOOM — it is a Linux-only component — and CI performs no network downloads for it; bundling requires the prebuilt ICD to be provided through `VROOOM_ICD_DIR`.

## Local agent status feed

Start OSminiAI-Desktop, `osminiai ui`, or `osminiai serve`. Open **Desktop Mini → Connect Any Agent** in the dashboard for the live endpoint. Any local script can report progress without a token. Keep the server bound to loopback.

```bash
osminiai companion say "Running tests" --agent Codex --ttl 60
osminiai companion say "Tests passed" --agent Codex --state done
osminiai companion status --json
osminiai companion clear --agent Codex
```

Send JSON to `POST /api/companion/status`. The first nonblank string in `message`, `thinking`, or `summary` supplies the required message (up to 240 characters). Omit `agent` for speech without a prefix. The newest of up to 16 agents speaks. Refresh `working` before 45 seconds, or set `ttl_secs` to 1–3600. Both `done` and `error` default to 15 seconds. Use `idle` to remove an entry. Reports appear in Live activity, so leave secrets out of messages.

```bash
curl -X POST http://127.0.0.1:7420/api/companion/status -H "Content-Type: application/json" -d '{"agent":"Codex","message":"Running tests"}'
curl -X DELETE 'http://127.0.0.1:7420/api/companion/status?agent=Codex'
```

Omit the agent from `DELETE` or `companion clear` to clear all reports. You can also POST `{"clear":true}` with an optional agent. Read `external_active` and `external_agents` from `GET /api/companion`.

For another machine, enable **Remote Agent Feed (Tailscale / LAN)** under **Connect Any Agent**. This opens a separate listener on all IPv4 interfaces (default port 7429, or an available port if busy). Only companion status reads, reports and clears are exposed. Use the displayed URL and Bearer token with `--url` and `--token`, or set `OSMINIAI_COMPANION_URL` and `OSMINIAI_TOKEN` for CLI commands and automatic progress reports. Prefer Tailscale for encryption. Plain LAN HTTP sends the token in cleartext.

The optional **Auto Port Forward** toggle asks your router to expose the listening port to the internet. It tries UPnP, then PCP, then NAT-PMP. Use the public URL shown in the dashboard because the router may assign a different port. Public commands use plain HTTP, so the token and messages travel unencrypted. Prefer Tailscale for encrypted access.

To relay accepted reports and clears from another serving instance, set `OSMINIAI_COMPANION_RELAY_URL` to the receiving Mini’s base URL and `OSMINIAI_TOKEN` to its token before starting the sending server.

The CLI tries `--url`, then `OSMINIAI_COMPANION_URL`, then `OSMINIAI_URL`, then the workspace discovery file (`OSMINIAI_HOME/desktop.json` if configured, followed by `./.osminiai/desktop.json`), then `~/.osminiai/desktop.json`. Set `OSMINIAI_USER_DIR` to replace the user-level directory. The server writes both files on startup and removes its own files on shutdown.

MCP clients can call `companion_say` with `message` and optional `agent`, `state`, and `ttl_secs`. HTTP MCP updates the serving instance directly. Stdio MCP discovers the running server like the CLI.

### Watch a coding agent

`osminiai companion watch` forwards short progress updates to Desktop Mini without making any LLM calls.

```bash
codex exec --json "Run the tests" | osminiai companion watch --agent Codex
osminiai companion watch --agent Codex -- codex exec --json "Run the tests"
osminiai companion watch --every 20 --file agent.jsonl
```

With no source or `-`, watch reads stdin. It reads a file from the beginning and follows new lines across truncation and rotation. After `--`, it runs the command and passes through stdout, stderr and the exit code even when Mini is unreachable.

Watch reports meaningful changes to plan steps, reasoning summaries and finished messages. It skips tool calls, drops duplicates and near-duplicates, and treats plain text lines as messages. The minimum gap is **12 seconds** by default. Set `OSMINIAI_WATCH_EVERY` or override it with `--every SECS` (minimum 5 seconds). Only the latest pending update is kept. Final done or error reports bypass the gap.

## CLI

```bash
osminiai
osminiai demo
osminiai mcp
osminiai companion say "Running tests" --agent Codex
osminiai companion status
osminiai companion clear
osminiai serve --bind 127.0.0.1:7420
osminiai serve --bind 127.0.0.1:7420 --open
osminiai ui
osminiai ui --browser
osminiai ui --port 7777 --no-open
osminiai ui --no-mini
osminiai ui --no-update-check

osminiai update
osminiai update --check

osminiai vfs write notes.txt "hello"
osminiai vfs write script.py --from-file ./script.py
osminiai vfs read notes.txt
osminiai snapshot create before-edit
osminiai snapshot rollback <id>

osminiai run --wat add.wat --func add
osminiai run -- hostname

osminiai adapters list
osminiai adapters set blender "C:\AI\box_jobs\blender\blender.exe"
osminiai adapters run headless_browser_dump_dom --html-path page.html --output dom.html
osminiai adapters run headless_browser_screenshot --url https://example.com --output shot.png --gpu --wait-ms 0 --width 1280 --height 720
osminiai adapters run headless_browser_screenshot --url https://example.com --output shot.png --ai-fast --wait-stable --timings
osminiai adapters run headless_browser_screenshot --url https://example.com --output shot.png --cpu-renderer vrooom
osminiai adapters run headless_browser_interact --width 1280 --height 720 --steps "[{\"action\":\"navigate\",\"url\":\"https://example.com\",\"wait_until\":\"load\"},{\"action\":\"wait_for\",\"expression\":\"document.readyState==='complete'\",\"timeout_ms\":5000},{\"action\":\"screenshot\",\"output\":\"shot.png\"}]"
osminiai adapters run headless_blender_render --scene scene.blend --output frame.png --engine CYCLES --device OPTIX
osminiai adapters run headless_blender_render --scene scene.blend --output frame.png --frame-start 1 --frame-end 24 --animation
osminiai adapters run headless_custom_run --name ffmpeg -- -y -i in.mp4 out.mp4
osminiai mounts add "D:\GameAssets" assets
osminiai mounts list

osminiai doctor
osminiai doctor --json

osminiai skills list
osminiai skills show page-snapshot
osminiai skills add ./skills/page-snapshot.json
osminiai skills run page-snapshot --var url=https://example.com --dry-run
osminiai skills run blender-preview --var script=scene.py
osminiai skills import ./skills --dry-run
osminiai skills export --all --out pipeline-pack.json
osminiai skills remove page-snapshot

osminiai tools catalog
osminiai tools install ffmpeg --dry-run
osminiai tools install ffmpeg jq node yt-dlp --dry-run
osminiai tools install my-tool --url https://example.com/tool.tar.gz --sha256 <hex> --bin bin/tool
osminiai tools list
osminiai tools remove ffmpeg

osminiai bench
osminiai bench --json

osminiai browser page-map https://example.com
osminiai browser page-map https://example.com --daemon --tab docs
osminiai browser profiles
osminiai browser tabs
osminiai browser daemon status
osminiai adapters run headless_browser_interact --tab scene --steps "[{\"action\":\"navigate\",\"url\":\"https://example.com\"},{\"action\":\"screenshot\",\"output\":\"shot.png\"}]"
osminiai visual diff before.png after.png
osminiai visual check shot.png
osminiai record start
osminiai record status
osminiai record save save-notes
osminiai record stop
osminiai ai status
osminiai ai summarize
```

Global flags: `--home <dir>`, `--session <id>`, `--memory-only`, `--no-mini`, `--no-update-check`.

## MCP

Stdio server (for Cursor, Claude Desktop, and other MCP clients):

```json
{
  "mcpServers": {
    "osminiai": {
      "command": "/absolute/path/to/osminiai",
      "args": ["mcp"]
    }
  }
}
```

HTTP daemon:

```bash
osminiai serve --bind 127.0.0.1:7420
```

- `POST /mcp` and `POST /rpc` accept JSON-RPC 2.0
- `GET /health`, `GET /v1/info`, `GET /v1/adapters`
- Skills JSON: `GET /v1/skills`, `GET /v1/skills/:name`, `POST /v1/skills`, `DELETE /v1/skills/:name`, `POST /v1/skills/:name/run`, `POST /v1/skills/import`, `GET /v1/skills/export`
- Tools JSON: `GET /v1/tools/catalog`, `GET /v1/tools`, `POST /v1/tools/install`, `DELETE /v1/tools/:name`
- `GET /ui` serves the local visual dashboard
- Dashboard JSON: `/v1/status`, `/v1/sessions`, `/v1/vfs`, `/v1/vfs/tree`, `/v1/vfs/file`, `/v1/snapshots`, `/v1/activity`, `/v1/events`, `/v1/demo`, `/v1/connect`
- Desktop Mini JSON (localhost): `GET /api/companion`, `POST /api/companion`, `POST /api/shutdown`
- AI suite JSON (localhost): `POST /v1/browser/page-map`, `GET/POST /api/recorder/*`, `GET/POST /api/approvals`, `POST /api/approvals/:id/decide`, `GET/POST /api/local-ai/*`

Example tool call:

```bash
curl -s http://127.0.0.1:7420/mcp \
  -H 'content-type: application/json' \
  -d '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"vfs_write","arguments":{"path":"hello.txt","content":"hi"}}}'
```

Core tools include session, VFS, snapshot, Wasm, native, HTTP, task, memory, and skill operations (`skills_list`, `skills_get`, `skills_save`, `skills_run`). Adapter tools are listed below.

## Headless Tool Adapter Layer

The `adapters` module lets agents drive heavy host tools with no GUI or window overhead. The Windows x64 and Linux x86_64 releases now bundle OSminiBrowser, a Chromium-based headless browser built in-house; Blender, FFmpeg, and similar binaries are still not bundled.

### Discovery

On startup the registry searches:

1. Config overrides in `$OSMINIAI_ADAPTERS` or `<home>/adapters.json`
2. If `<home>/adapters.json` is missing, `adapters.json` next to the `osminiai` executable (handy for portable Windows zips)
3. Extra search paths from that config
4. `PATH`
5. Standard install locations for the current OS

For the browser binary, launches and `adapters list` use this order:

1. An explicit `browser` override (`osminiai adapters set browser ...`)
2. The bundled OSminiBrowser in an `osminibrowser/` folder next to the `osminiai` executable, when present (`headless_shell` or, as a secondary name, `chrome-headless-shell`)
3. Extra search paths from that config, then `PATH`, then the standard Chrome/Edge/Chromium install locations

When `--ai-fast` is on with GPU off, a `chrome-headless-shell` binary found on the extra search paths, `PATH`, or in Playwright's cache is preferred over full Chrome — but only after any explicit override and the bundled OSminiBrowser. Because the bundled binary is named `headless_shell`, it automatically gets the headless-shell launch flags.

Register a portable tool without editing JSON by hand:

```bash
osminiai adapters set blender /opt/blender/blender
```

On Windows PowerShell:

```powershell
.\osminiai.exe adapters set blender "C:\AI\box_jobs\blender\blender.exe"
.\osminiai.exe vfs write scene.py --from-file .\scene.py
Get-Content .\page.html -Raw | .\osminiai.exe vfs write page.html --stdin
```

`adapters_list` (MCP), `GET /v1/adapters`, and `osminiai adapters list` report which tools are available on the current host.

### Runtime contract

Every `HeadlessAdapter` run:

- Checks session capabilities (`allow_adapters`, `allow_exec`, VFS write/read, optional snapshot)
- Checks adapter policy (`allow_browser`, `allow_blender`, `allow_custom`)
- Stages VFS inputs into a scoped temp run directory
- Enforces timeouts and stdout/stderr/output caps
- Imports generated files back into the session VFS
- Optionally creates a snapshot after a successful run

Browser runs use a short temp directory because Chromium process-singleton sockets have a tight Unix path limit. If a Chromium build writes the DOM, screenshot, or PDF and then stays alive, the adapter treats the finished artifact as success and stops the process tree.

### Built-in adapters

**Browser (`browser`)** drives Chromium, Google Chrome, or Edge with `--headless=new` and `--no-sandbox` on Unix. `--disable-gpu` stays on by default. On Linux, software rendering also passes `--enable-unsafe-swiftshader` so WebGL can still draw. On Windows, software rendering uses plain `--disable-gpu` so Chrome can keep the faster `d3d11-warp-webgl` path; pass `--swiftshader` only when you explicitly want SwiftShader. Pass `gpu: true` or `--gpu` to keep hardware acceleration, including ANGLE/D3D11 on Windows for WebGL and Three.js pages. Headless Chrome also disables background timer throttling so a hidden page cannot stretch waits. On Windows, headless Chrome keeps the host `LOCALAPPDATA` and related system folders, while OSminiAI’s own isolated profile stays under the OSminiAI home directory.

### Linux CPU renderers: SwiftShader and VROOOM

On Linux, when no hardware GPU is used, OSminiAI renders WebGL through a CPU (software) Vulkan backend. The default is **SwiftShader** — safe, unchanged from earlier versions. **VROOOM** (Google's Vulkan software ICD, written in Rust, Apache-2.0) is an opt-in alternative that can be faster for heavy WebGL / Three.js / 3D pages on CPU-only machines. VROOOM is Linux-only; on Windows and macOS the setting is ignored (a short note goes to stderr) and behavior is unchanged.

Pick a CPU renderer in one of three ways, in this precedence order:

1. The CLI flag on a browser adapter run: `osminiai adapters run headless_browser_screenshot --url ... --cpu-renderer <swiftshader|vrooom|auto>`
2. The `cpu_renderer` tool argument in JSON args or MCP browser tools (`"cpu_renderer": "vrooom"`)
3. The environment variable `OSMINIAI_CPU_RENDERER=<swiftshader|vrooom|auto>`

Values are case-insensitive; an invalid value fails with a clear error listing `swiftshader, vrooom, auto`. The existing `--swiftshader` boolean keeps working and means SwiftShader.

- **Default (no setting):** SwiftShader on Linux, with the same flags as before. This stays the safe default.
- **`vrooom` (explicit):** use VROOOM when the bundled ICD and its required libraries are present — even if a hardware GPU exists (but if `--gpu` is set, the hardware path wins as always). If VROOOM prerequisites are missing, OSminiAI never fails the render: it falls back to SwiftShader and prints one short warning on stderr.
- **`auto`:** pick VROOOM only when no hardware GPU is detected, the bundled VROOOM ICD (library + manifest) is present, and `libwayland-client.so.0`, `libxcb.so.1`, and `libxcb-shm.so.0` are all resolvable; otherwise SwiftShader.

When VROOOM is selected, the browser launch swaps the SwiftShader flags for the VROOOM backend (`--use-gl=angle --use-angle=vulkan --ignore-gpu-blocklist --enable-features=Vulkan`) and sets `VK_ICD_FILENAMES` and `VK_DRIVER_FILES` on the browser child process to the bundled ICD manifest. Browser children run with a cleared environment, so these variables are set explicitly for VROOOM and never leak into SwiftShader runs. The renderer choice is part of the warm-browser pool key, so switching renderers relaunches the browser.

The bundled VROOOM files live in a `vrooom/` folder next to the `osminiai` executable (alongside `osminibrowser/`): `libvulkan_vrooom.so`, `vrooom_icd.json` (the manifest stores the relative library path), and `LICENSE-VROOOM.txt`. VROOOM is Apache-2.0 licensed; the license file ships in the tarball. For testing or custom layouts, `OSMINIAI_VROOOM_DIR` points OSminiAI at a different directory containing those files. Library resolution checks `/lib`, `/usr/lib`, `/lib/x86_64-linux-gnu`, `/usr/lib/x86_64-linux-gnu`, `/usr/lib64`, and `LD_LIBRARY_PATH` entries, then the `ldconfig` cache.

### osminiai doctor

`osminiai doctor` prints a short human report of the rendering environment: the OS and arch, whether a hardware GPU was detected (on Linux, by looking for `/dev/dri/renderD*` render nodes), the bundled browser path, and SwiftShader/VROOOM readiness. `osminiai doctor --json` emits a stable JSON schema that AI agents can read:

```json
{
  "version": "1.8.4",
  "graphics": {
    "os": "linux",
    "arch": "x86_64",
    "hardware_gpu_detected": false,
    "hardware_gpu_evidence": "render nodes found under /dev/dri: /dev/dri/renderD128",
    "bundled_browser": "/opt/osminiai/osminibrowser/headless_shell",
    "cpu_renderers": {
      "swiftshader": { "available": true },
      "vrooom": {
        "installed": true,
        "usable": true,
        "icd_path": "/opt/osminiai/vrooom/vrooom_icd.json",
        "missing": [],
        "required_libs": {
          "libwayland-client.so.0": true,
          "libxcb.so.1": true,
          "libxcb-shm.so.0": true
        }
      }
    },
    "configured_cpu_renderer": "swiftshader",
    "default_cpu_renderer": "swiftshader",
    "recommended_cpu_renderer": "vrooom",
    "hint": "Use --cpu-renderer vrooom (or OSMINIAI_CPU_RENDERER=vrooom) for heavy WebGL/Three.js/3D pages on CPU-only Linux when vrooom.usable is true; otherwise SwiftShader. On machines with a hardware GPU, prefer --gpu."
  }
}
```

`bundled_browser` is `null` when no bundled OSminiBrowser is found. `configured_cpu_renderer` reflects `OSMINIAI_CPU_RENDERER` when set (an invalid value makes the command fail with the valid values listed) and `default_cpu_renderer` otherwise. `recommended_cpu_renderer` is `vrooom` only when Linux + no hardware GPU + `vrooom.usable` are all true; otherwise `swiftshader`. On non-Linux hosts the `vrooom` object reports not-applicable (`installed: false`, `usable: false`) and the recommendation is `swiftshader`.

OSminiAI keeps one isolated browser profile per renderer mode in `<home>/browser-profiles/<mode>` (`gpu`, `software`, or `ai-fast`). That folder keeps Chrome’s `ShaderCache`, `GrShaderCache`, `GPUPersistentCache`, and `Code Cache` between runs, which is what makes a cold Windows WebGL launch fast. A lock file stops two runs from sharing the same profile at once. If the cached profile is busy, OSminiAI falls back to a temporary profile and deletes that temporary folder on exit. It never opens your real Chrome profile. Pass `--fresh-profile` or `fresh_profile: true` when a test needs a brand-new empty profile.

Navigation finishes at a clear point in the page lifetime. The default is the `load` event, the same point Playwright and Puppeteer use. Pass `wait_until` / `--wait-until` as `domcontentloaded`, `load`, or `networkidle` when you need a different point. Later steps do not wait for the page to go idle unless you ask for that. `wait_ms` / `--wait-ms` is an optional extra pause after navigation. The wait happens in OSminiAI itself, so a busy page cannot stretch `4500` ms into a longer pause. The default is `0`, so OSminiAI does not sleep unless you request it. The maximum is `120000`. Pass `--wait-stable` or a `wait_stable` step to wait until the page stops changing. By default OSminiAI hashes a tiny in-page sample instead of taking a full PNG on every poll: a visible WebGL canvas is drawn onto a 64×48 offscreen canvas, and plain pages use a lightweight DOM and layout hash. If that hash cannot be read, it falls back to a small JPEG screenshot. The step result reports `method` (`canvas-hash`, `dom-hash`, or `cdp-jpeg`), `polls`, `duration_ms`, and `stable`.

`--ai-fast` / `ai_fast: true` is the speed mode for AI agents. When `--gpu` is off, OSminiAI prefers `chrome-headless-shell` if that binary is installed, including Playwright’s cache or `PATH`. `--ai-fast` also blocks common analytics, ads, tag managers, and telemetry, and it turns off CSS animations and transitions so the page settles immediately. `--block-media` skips audio, video, and font files such as `.mp3`, `.mp4`, `.woff`, and `.ttf`. `--block-urls` adds your own URL patterns. `--timings` includes phase timings in the JSON result: `profile_mode`, `browser_launch_ms`, `cdp_connect_ms`, `navigate_ms`, `wait_ms`, `screenshot_ms`, and `total_ms`.

`--auto` is on by default. After a browser run, OSminiAI records a small site profile in `<home>/site-profiles.json`, keyed by origin such as `https://example.com`. If a site used WebGL, WebGL2, or WebGPU and this is Windows with a hardware GPU, later runs for that origin turn on `--gpu` automatically. Plain 2D pages prefer `--ai-fast` and `chrome-headless-shell` when that binary is available. Learned media, font, and tracker URLs become suggested block patterns. Pass `--no-auto` or `auto: false` to ignore those learned settings. Explicit `--gpu` or `--ai-fast` still win. Use `osminiai browser profiles` to view the learned profiles, or `osminiai browser profiles --clear` to forget them.

`--tab <name>` or `--reuse-tab` keeps a named live tab open after the call. If that tab is already on the same URL, OSminiAI skips the reload unless you pass `--force-reload`. Later `eval_js`, `click`, `wait`, and `screenshot` steps run on the already-loaded page, and the step result records `skipped_navigate: true` when a reload was skipped. At most 8 live tabs stay open, and idle tabs are cleaned up. Use `osminiai browser tabs` to list them, or `osminiai browser tabs --close scene` to close one.

`--daemon` on a browser command, or `auto_daemon` in settings, sends the call to a warm background browser daemon. If none is running, OSminiAI starts one in the background with `--no-mini --no-update-check --idle-timeout-secs 300`. The daemon writes `<home>/browser-daemon.json`, keeps live tabs warm, and exits after 5 minutes of inactivity. Use `osminiai browser daemon start`, `status`, or `stop` to manage it.

| Tool | Result |
| --- | --- |
| `headless_browser_dump_dom` | Rendered HTML after JavaScript, optionally saved into the VFS |
| `headless_browser_screenshot` | PNG screenshot written into the VFS |
| `headless_browser_pdf` | PDF export written into the VFS |
| `headless_browser_interact` | Runs a JSON list of Chrome DevTools steps and saves screenshots or HTML into the VFS |
| `headless_browser_page_map` | Returns a compact numbered list of visible buttons, links, and fields |
| `headless_browser_observe` | Returns the page map plus a blank-frame check, without sending a screenshot unless you ask |
| `visual_diff` | Compares two PNG files, or checks whether one picture looks blank |
| `headless_browser_close` | Closes the warm Chrome process kept by `serve`, `ui`, or `mcp` |
| `headless_browser_list_tabs` | Lists named live tabs that are still open |
| `headless_browser_close_tab` | Closes one named live tab |

Pass `url` (`http://`, `https://`, or `file://`) or `html_path` (a VFS file). Optional fields: `output`, `width`, `height`, `device_scale_factor`, `snapshot`, `timeout_ms`, `gpu`, `cpu_renderer` (`swiftshader`, `vrooom`, or `auto`, Linux-only), `wait_ms`, `wait_until`, `wait_stable`, `init_script`, `close_browser`, `ai_fast`, `fresh_profile`, `swiftshader`, `block_media`, `block_urls`, `timings`, `auto`, `no_auto`, `tab`, `reuse_tab`, `force_reload`, `daemon`.

`init_script` is JavaScript that runs before any script on the page, on every navigation in that call. Use it to set `localStorage`, `sessionStorage`, or window flags without loading the page twice.

Interactive steps: `navigate`, `wait_ms` / `wait`, `wait_stable`, `wait_for`, `wait_for_selector`, `click`, `type`, `eval_js`, `init_script` / `evaluate_on_new_document`, `set_viewport`, `screenshot`, `dump_dom`, `page_map`, `observe`, `click_ref`, `type_ref`, `list_tabs`, and `close_tab`. `wait_for` and `wait_for_selector` check the condition inside the page until it is truthy or `timeout_ms` expires, and survive page navigations during the wait (thrown JavaScript errors fail immediately). Both accept an optional `polling` field: `"raf"` (default — checks immediately, then on every `requestAnimationFrame` like Playwright's `wait_for_function`, avoiding timer delays during heavy main-thread frames), `"mutation"` (checks immediately, then via `MutationObserver` on DOM changes), `"interval"` (host-side `Runtime.evaluate` polling using adaptive 20/50/100 ms intervals or an explicit `interval_ms`), or a positive millisecond integer (e.g. `"polling": 100`). `headless_browser_interact` can take several `screenshot` steps on one live page, so a heavy 3D scene can load once and then capture more camera angles or UI states without reloading. The JSON result lists every saved screenshot path and the time spent on each step. `headless_browser_interact` accepts `width`, `height`, and `device_scale_factor`, and `set_viewport` can change the size between screenshots. Chrome listens only on `127.0.0.1`.

A page map is a short numbered list such as `[1] button "Sign in"`. After that, an assistant can click or type by number (`click_ref: 1`, `type_ref: { "ref": 2, "text": "hello" }`) instead of guessing pixel positions or sending a large screenshot on every step. Screenshot and interact calls can also set `check_blank` or `diff_against` to see whether a picture is blank or how much it changed.

A single command-line call starts Chrome, does the work, and shuts Chrome down so the command can exit, unless `--daemon` or a named live tab is in use. The cached profile folder stays on disk for the next call. `osminiai serve`, `osminiai ui`, and `osminiai mcp` keep one warm Chrome process and reuse it across calls. Without `--tab`, each call still gets a fresh page. With `--tab`, the named live tab stays open for the next call. That warm process closes when the session ends, after idle time, or when you call `headless_browser_close`. If Chrome dies, the next call starts it again.

**Blender (`blender`)** drives `blender -b`:

| Tool | Result |
| --- | --- |
| `headless_blender_render` | Renders a staged `.blend` scene, one frame, or a frame range into the VFS |
| `headless_blender_python` | Runs a staged Python script in background Blender |

Render options: `frame` (or `--frame` / `-f`), `frame_start`, `frame_end`, `animation` (`-a`), `engine` (`EEVEE`, `CYCLES`, `WORKBENCH`), and `device` (`OPTIX`, `CUDA`, `HIP`, `METAL`, `CPU`). Engine and device presets also write a tiny bootstrap script so Blender 4.x and 5.x can pick the matching Eevee name and Cycles device.

### Read-only host mounts

Large texture or game-asset folders can stay on disk. Register them once, then read them as `mounts/<alias>/...`. Writes still go only into the session workspace, and paths or symlinks that escape a mounted folder are rejected.

```bash
osminiai mounts add /data/game-assets assets
osminiai vfs read mounts/assets/hero/readme.txt
osminiai adapters run headless_blender_render --scene mounts/assets/hero.blend --output hero.png
```

You can also pass `--mount-ro /data/game-assets:assets` for one run, or add `mounts_ro` entries to `adapters.json`.

**Custom CLI (`custom`)** registers any other headless tool (`ffmpeg`, `python`, `soffice --headless`, …) with allowed flags and VFS input/output mapping.

Example `<home>/adapters.json`:

```json
{
  "overrides": {
    "browser": "/usr/bin/google-chrome",
    "blender": "/usr/bin/blender"
  },
  "extra_paths": ["/opt/tools/bin"],
  "timeouts": {
    "browser": 30000,
    "blender": 120000
  },
  "mounts_ro": [
    {"alias": "assets", "host_path": "/data/game-assets"}
  ],
  "custom": [
    {
      "name": "ffmpeg",
      "binary": "ffmpeg",
      "candidates": ["ffmpeg"],
      "allowed_flags": ["-y", "-i", "-vf"],
      "timeout_ms": 30000
    }
  ]
}
```

Custom runs accept `name`, `args`, `inputs`, `outputs`, `stage_workspace`, and `snapshot`. Flags missing from `allowed_flags` are rejected. Use `"allowed_flags": ["*"]` only when you intend to permit every flag.

## Skills

A skill is a small JSON recipe that regular people and AI assistants can save, share, and run. Each recipe lives in `<home>/skills/<name>.json`. If that folder does not have the skill, OSminiAI also looks in a `skills/` folder next to the `osminiai` program, the same way it looks for `adapters.json`.

A skill has a kebab-case `name`, a plain-English `description`, optional `inputs`, and an ordered list of `steps`. By default OSminiAI saves a snapshot before the first step (`snapshot_before: true`). Set `rollback_on_error: true` if a failed step should restore that snapshot automatically.

Steps call OSminiAI's own tools: `vfs_read`, `vfs_write`, `snapshot`, `http_fetch`, `wasm_run`, `run_skill`, or `adapter` with a tool such as `headless_browser_screenshot`, `headless_browser_interact`, `headless_blender_python`, `headless_blender_render`, or `custom`. Use `{{input_name}}` for inputs and `{{steps.<id>.stdout}}` for a previous step's output. A skill can list `depends_on` names, and `run_skill` can call another skill as a step. OSminiAI rejects dependency cycles. Skills never skip session permissions, read-only mounts, or custom adapter flag allowlists.

You can import one skill JSON file, a bundle (`{ "version": 1, "skills": [ ... ] }` or a top-level array), or a folder of JSON files. Existing skills are skipped unless you pass `--overwrite`. `--dry-run` previews the import without writing files.

Two example recipes ship in `skills/`:

- `page-snapshot` captures a web page screenshot and writes a short metadata file
- `blender-preview` runs a Blender Python script, then renders a preview image

```bash
osminiai skills list
osminiai skills show page-snapshot
osminiai skills run page-snapshot --var url=https://example.com
```

On Windows PowerShell:

```powershell
.\osminiai.exe skills list
.\osminiai.exe skills show page-snapshot
.\osminiai.exe skills add .\skills\page-snapshot.json
.\osminiai.exe skills run page-snapshot --var url=https://example.com --dry-run
.\osminiai.exe skills run blender-preview --var script=scene.py --session default
Get-Content .\skills\page-snapshot.json -Raw | .\osminiai.exe skills add --stdin
.\osminiai.exe skills import .\skills --overwrite
.\osminiai.exe skills export --all --out .\pipeline-pack.json
Get-Content .\pipeline-pack.json -Raw | .\osminiai.exe skills import --stdin
```

From an AI app, call MCP tools `skills_list`, `skills_get`, `skills_save`, `skills_run`, `skills_import`, and `skills_export`. From a browser, open `/ui` and use the **Skills** tab to import or export a workflow.

## Tools

OSminiAI can install portable copies of common tools into `<home>/tools/<name>/` without changing system folders. The curated catalog includes `ffmpeg`, `uv`, `node`, `jq`, `ripgrep`, `yt-dlp`, `imagemagick`, and `blender`. At install time OSminiAI asks GitHub for the latest release and picks the matching asset, so download links do not have to be hardcoded. Node.js is resolved from the official `https://nodejs.org/dist/` index and the current LTS build, then checked against `SHASUMS256.txt`. You can override or add catalog entries in `<home>/tools-catalog.json`.

Portable installs are the default. Downloads must use HTTPS unless you pass `--allow-http` for a local test server. SHA-256 is checked when you provide it or the release publishes a checksum file. Archives cannot escape the tool folder. `.zip`, `.tar.gz`, `.tar.xz`, and `.7z` archives are supported. After install, OSminiAI writes the binary path into `<home>/adapters.json`. You can install one tool or several in a single command.

System package managers (`winget`, `scoop`, `brew`, `apt-get`) stay off unless `allow_system_install` is true in `<home>/tools-policy.json` or you pass `--system`, and the package is on the catalog or `allowed_system_packages` allowlist. `--dry-run` shows the resolved URL or command first.

```bash
osminiai tools catalog
osminiai tools install jq --dry-run
osminiai tools install ffmpeg jq node yt-dlp --dry-run
osminiai tools install jq
```

On Windows PowerShell:

```powershell
.\osminiai.exe tools catalog
.\osminiai.exe tools install ffmpeg --dry-run
.\osminiai.exe tools install ffmpeg jq node yt-dlp --dry-run
.\osminiai.exe tools install my-tool --url https://example.com/tool.zip --bin tool.exe
.\osminiai.exe tools remove my-tool
```

From an AI app, call MCP tools `tools_catalog`, `tools_list`, `tools_install`, and `tools_remove`. From a browser, open `/ui` and use the **Tools** tab.

## AI suite (v1.6.0)

These tools help people and AI assistants work faster with less back-and-forth.

1. **Page map.** `osminiai browser page-map <url>` lists the visible controls on a page. Assistants can then click or type by number.
2. **Picture checks.** `osminiai visual check shot.png` says if a picture looks blank. `osminiai visual diff a.png b.png` says how much changed and where.
3. **Record as Skill.** Turn recording on, do the work once, then save it as a skill. Later you can run that skill locally in milliseconds with no AI tokens.
4. **Approvals.** Off by default, so scripts never hang. When you turn it on, Mini and the dashboard ask before deletes, tool installs, or writes outside the workspace. If nobody answers, the request times out safely.
5. **Optional local AI.** If Ollama is running, OSminiAI can suggest snapshot names and one-line summaries. If Ollama is not running, the usual plain wording is used. Local AI stays off until you turn it on.

For extra speed, `headless_browser_observe` returns the compact page map and a blank-frame check in one call. When local AI is on, `local_ai_act` can pick a numbered control from a plain-English instruction. If local AI is off, it still returns the page map so the assistant can choose.

## Tests

```bash
cargo test
cargo build --release
```

Adapter tests use stub Chrome, Blender, and FFmpeg scripts, so `cargo test` passes on machines without those applications installed. Coverage includes discovery, argument construction, Chrome GPU flags, Windows versus non-Windows SwiftShader defaults, the Linux SwiftShader/VROOOM CPU renderer flags and `cpu_renderer` parsing (CLI flag, JSON arg, env var, invalid values, fallback decisions, VROOOM readiness with temp directories), the `osminiai doctor` JSON schema, timer-throttling flags, persistent browser profiles, lock fallback, `--fresh-profile`, `--ai-fast` blocked URLs, `--block-media`, reduced-motion CSS, `wait_stable`, site-profile auto GPU and headless-shell choices, named live-tab reuse, daemon metadata, multi-shot screenshots, default `wait_ms` of 0, `wait_until` parsing, the DevTools step runner, `wait_for` (including `"raf"`, `"mutation"`, `"interval"`, error propagation, and navigation survival), `wait_for_selector`, `init_script`, interact viewport and `set_viewport`, warm Chrome reuse and idle relaunch, read-only mount path checks, Blender frame-range and device args, `vfs write --from-file` / `--stdin`, portable `adapters.json` lookup, `adapters set`, policy and capability checks, VFS staging and output import, timeouts, MCP tool registration, skill recipe validation, template substitution, snapshot rollback, `--dry-run`, CLI/HTTP/MCP skill commands, the Skills dashboard tab, multi-tool portable installs, `.zip` / `.tar.gz` / `.tar.xz` / `.7z` extraction, and catalog resolution for `ffmpeg`, `node`, `jq`, and `yt-dlp` on Linux x86_64 and Windows x86_64. When Chrome is installed, a live test also checks screenshot pixel size and `localStorage` setup before page scripts.

## Benchmarks

| Comparison | Result |
| --- | --- |
| Cold CLI start vs Docker `alpine true` (193.62 ms) | **1.81 ms**, **107.03×** faster |
| Warm isolated session create vs `sh -c true` | **106 µs**, **3.67×** faster |
| 200-file snapshot+rollback, 5 files changed, vs directory copy / Git | **3.09 ms**, **4.21×** / **9.09×** faster |
| 50 concurrent agent sessions | **11.19 ms**, **4468 sessions/s** |

`osminiai bench` runs a reproducible head-to-head suite and prints a Markdown comparison table with median, p95, speedup, and percent time saved. `--json` emits the same measurements as JSON. Public numbers from the release build on the Linux measurement host are in [BENCHMARKS.md](BENCHMARKS.md). Browser timings against Playwright on the same machine are in that file too, from `python3 scripts/browser-bench.py`.

On that host, warm isolated session create was **72.8%** faster than `sh -c true` (3.67x). Cold CLI start was **107.03x** faster than Docker `alpine true` (**193.62 ms** median). A 200-file snapshot+rollback that changes 5 files was **4.21x** faster than directory copy and **9.09x** faster than Git. The same 200-file cycle with every file rewritten was **6.0%** faster than directory copy and **55.6%** faster than Git. Read [BENCHMARKS.md](BENCHMARKS.md) for the full table, including the Wasm vs `python3` subprocess comparison and the note that the Python median is dominated by interpreter startup.

## Demo numbers

Measured with `./target/release/osminiai demo` on the Linux build host (release profile, LTO):

| Step | Time |
| --- | --- |
| Kernel boot | 227 µs |
| VFS write + append | 160 µs |
| Snapshot create | 165 µs |
| Snapshot rollback | 72 µs |
| Wasm `add(19, 23)` | 204 µs |
| WASI hello | 157 µs |
| Scheduler (3 tasks, deps + priority) | 6 ms |
| Shared memory set/get | 10 µs |

Release binary size on that host: 9.5 MiB. Re-run `osminiai demo` on your machine for local numbers.

A live headless Chrome dump-dom of a VFS HTML file with an inline script completed in 630 ms on the same host and imported the rendered DOM (`js-ok`) back into the session workspace.

## Contributing

Issues and pull requests are welcome. Please run `cargo test` before opening a pull request. By contributing, you agree that your contributions are licensed under the same dual-license terms as the project.

## License (AGPL-3.0 + Commercial)

OSminiAI is **dual-licensed**:

- **Free and open source under the [GNU AGPL-3.0](LICENSE)** for personal use, research, and open-source projects.
- **Commercial licenses (Pro $29/yr and Studio $149/yr)** are available at [osminiai.org/#pricing](https://osminiai.org/#pricing) for businesses that want to use or embed OSminiAI in closed-source commercial products without the AGPL-3.0 copyleft requirements, plus commercial support.

See [COMMERCIAL-LICENSE.md](COMMERCIAL-LICENSE.md) for a plain-English explanation of both options.
