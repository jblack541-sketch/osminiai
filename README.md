# OSminiAI

[![License: AGPL-3.0 / Commercial](https://img.shields.io/badge/license-AGPL--3.0%20%2F%20Commercial-blue.svg)](COMMERCIAL-LICENSE.md)
[![Website: osminiai.org](https://img.shields.io/badge/website-osminiai.org-6f42c1.svg)](https://osminiai.org)
[![Rust 1.92+](https://img.shields.io/badge/rust-1.92%2B-orange.svg)](https://www.rust-lang.org)
[![Windows & Linux](https://img.shields.io/badge/platform-Windows%20%7C%20Linux-lightgrey.svg)](https://github.com/jblack541-sketch/osminiai/releases/latest)

## Install

[Agent setup guide](docs/agents.md) · [Site copy](https://osminiai.org/agents.md)

On Linux x86_64 or Linux ARM64 (Ubuntu 24.04 or newer), run `curl -fsSL https://osminiai.org/install.sh | sh`. On Windows x64, run `irm https://osminiai.org/install.ps1 | iex` in PowerShell. Both installers verify the release checksum and install for your user. You can also run [install.sh](scripts/install.sh) or [install.ps1](scripts/install.ps1) from this checkout.

Open a new terminal and run `osminiai --version`, `osminiai guide` and `osminiai connect --list`. Preview changes with `osminiai connect --all --dry-run`. Run `osminiai connect --all` to register detected agents, then restart them. Use `--instructions` to include usage notes.

Daily CLI update checks are off by default. Use `osminiai update --auto on` to stage verified releases for the next launch and `osminiai update --rollback` to restore the previous version. To remove the installation, run the installer with `--uninstall` or `-Uninstall`. Workspaces are preserved.

## Free AI Stack

The [Free AI Stack](free-ai-stack/README.md) adds a switchboard on this PC that sends requests to the AI you choose. Start with one free cloud service (within its limits) or private chat on this PC with Ollama. Keep keys in the private settings file (`.env`).

OSminiAI brings all of this together as one AI workstation: your PC for agents, private chat and pictures; free cloud AI; a cloud graphics card for heavy jobs; and an optional free cloud server for when your PC is off. The assistant asks what you want to do and checks your computer, then sets up and tests only the parts you need, one at a time. Paste the same message later to continue. Only you make accounts, enter keys or a payment card, and approve costs.

Let your AI set it up for you. Paste this into any assistant, including a free one:

```text
Set up my OSminiAI workstation and resume any earlier setup. Use the guide AGENT-SETUP.md in my existing free-ai-stack folder. If you can't find that folder, read https://raw.githubusercontent.com/jblack541-sketch/osminiai/main/free-ai-stack/AGENT-SETUP.md and get the files from https://github.com/jblack541-sketch/osminiai/archive/refs/heads/main.zip. Ask me in everyday words what I want to do, check what my computer can run, and recommend only what I need from these parts: my PC for agents, private chat and pictures; free cloud AI; a cloud graphics card for heavy jobs; and an optional free cloud server for when my PC is off. Set up and test one part at a time. If you can run commands on my computer, do the work yourself; if you can only chat, guide me one step at a time and wait for me. Keep my existing settings. Use OSminiAI's built-in features (browser, workspace, snapshots, skills, portable tools and Team) whenever they can do the job instead of separate tools; offer turning on Keep logins with my OK for signed-in websites; and if OSminiAI cannot do a job, use another tool and say why. Linux ARM64 includes the bundled OSminiBrowser and VROOOM. Blender has no official Linux ARM64 build, so run heavy Blender renders on the person's own PC with Blender installed. Tell me plainly which steps only I can do: making accounts, entering keys or a payment card, and approving costs. I will enter keys myself into the private .env file; never ask for them in chat or show them. Keep private, personal and adult work on my computer. Ask me before large downloads or anything that can cost money. Finish with a plain summary of what is working, what is not set up and what failed, then help me create my first agent and get one real reply.
```

The built-in `setup-free-stack` skill writes that message into your workspace. `free-stack` checks which local programs answer. Choose `local-private` (Ollama) for private chat. It never falls back to the cloud.

## Team in v1.9.3

- **Automatic Route rule.** When Route outputs to OSminiAI turns on for a bot, it receives one Team message with the rule: Before every reply run `osminiai team route --bot <NAME> --json`; on exit 0 reply only via `osminiai team post` and send nothing in chat. Posting retries for ~30s. If the host is briefly unreachable, the post goes to the local outbox (exit 0, state: "queued"). Do not fall back to chat when queued. Fall back to chat only after 10+ minutes of host unreachability or a non-retryable error, and say why. Repeating the toggle while on sends nothing. Wake bodies include `route_rule` while routing is on.
- **`osminiai team route --all --json`** lists every bot's effective route state read-only, on the host or remotely with the bot token (GET `/api/team/routes`). `--all on|off` still configures the dashboard.
- **Needs you.** Bots forward questions with `osminiai team post --needs-you --question "..." --option A --option B --link <url>` and approval prompts with `--approval --question "..." --link <url>`. Mini and the Team card highlight them. Options and typed answers return to the bot as replies. Approval cards link back to the bot's chat.
- **Pair phone.** Pair the Mini Android app by QR code with a scoped phone token.

## Team inbox in v1.9.1

On the host PC, use the running dashboard or Team feed directly with the same OSminiAI home. No `team join` is needed. Try `osminiai team route --bot SomeBot --json` (exit 3 means routing is off). A shared connection can omit `bot` or leave it empty. Supply `--bot NAME` for commands that require an identity.

`osminiai team inbox --bot NAME --wait 30 --json` delivers pending active messages. Use `--all` for active history across agents. Clear moves messages, posts and their files into the host's `team/archive/` directory. The CLI also writes a private JSONL copy on the agent machine. Export makes a snapshot without clearing.

```sh
osminiai team inbox clear --bot NAME --keep 20 --yes --json
osminiai team inbox clear --all --before 2026-01-01 --yes
osminiai team inbox export --include-archived --out team.jsonl
osminiai team inbox restore --id MESSAGE_ID --yes
osminiai team inbox purge --bot NAME --confirm-permanent --yes
```

Dates use midnight UTC or an RFC3339 timestamp. Omit `--out` for `team/archive/export-YYYY-MM-DD.jsonl` under the local home. Restore accepts `--bot NAME`, `--archive FILE` (a host archive filename), or `--all`. Purge permanently removes the selected host records and attachments. Independent exports and agent copies survive. Use `--all` instead of `--bot NAME` to purge the entire host archive. Both confirmation flags are required.

In Team → Agents, open **Show archived / Recover** to see archive size, restore items or enable auto-clear. Auto-clear defaults off and archives older items on writes by age in days or by the number of recent items to keep. Disable it before restoring history you want to keep active indefinitely. Mini chat also has a Clear button.

On Windows x64 and Linux (x86_64 and ARM64), `osminiai setup --shortcut --autostart --yes --json` sets up desktop/Start Menu (or application menu) shortcuts and startup entries (and adds the install folder to user PATH on Windows). Open a new terminal after setup. Remove these integrations with `osminiai setup --uninstall --yes --json`. The PowerShell installer supports `-Uninstall` for full removal. Linux `install.sh --uninstall` restores a backed-up launcher.

macOS is not supported yet. Run OSminiAI on Windows x64, Linux x86_64, or Linux ARM64 (Ubuntu 24.04 or newer, with the bundled OSminiBrowser and VROOOM). An agent on macOS can connect to a Team host on Windows or Linux over HTTP.

## What is OSminiAI?

OSminiAI is a tiny, safe workspace for running AI assistants on Windows or Linux. It starts in a split second, gives each assistant its own private folder, and lets you undo a mistake by restoring a saved snapshot. It can also use tools like Chrome or Blender in the background, without installing Docker or a virtual machine.

It is one small program (a single `osminiai` binary, written in Rust) that you download and run on your own computer. No account is needed.

**Download OSminiAI v1.9.22:** [Linux x86_64](https://github.com/jblack541-sketch/osminiai/releases/download/v1.9.22/osminiai-v1.9.22-linux-x86_64.tar.gz) · [Windows x86_64](https://github.com/jblack541-sketch/osminiai/releases/download/v1.9.22/osminiai-v1.9.22-win64.zip) · [Linux ARM64](https://github.com/jblack541-sketch/osminiai/releases/download/v1.9.22/osminiai-v1.9.22-linux-arm64.tar.gz) · [SHA256SUMS.txt](https://github.com/jblack541-sketch/osminiai/releases/download/v1.9.22/SHA256SUMS.txt) · [all releases](https://github.com/jblack541-sketch/osminiai/releases) · [osminiai.org](https://osminiai.org/#download)

## What's new in v1.9.22

- **Live progress in Activity and Watch.** Built-in agents and external Team bots now report progress to the Activity feed and Watch screen as they work. When Team wakes a bot, its run shows **Working** right away. The sidebar Activity tab and the Watch Details log refresh automatically without flickering.
- **Windows desktop repair and startup.** If a repair stops halfway through, OSminiAI tries again the next time you open it. Starting the command-line program as `OSminiAI-Desktop.exe` with no arguments no longer opens a black command window.
- **Watch on a fresh install.** Watch now sets up the default agent automatically, so you can see it without visiting Agents first.
- **Clearer Windows diagnostics.** On Windows, `osminiai doctor` no longer reports Linux-only `.so` files as missing.
- **Android Mini companion 1.9.22 (`versionCode` 22).** Signed with the same release key as the previous version.

### Earlier in v1.9.21

- **Automatic tool detection.** OSminiAI detects tools already installed on your computer (Blender, ffmpeg, Node, Python, Git, ImageMagick, yt-dlp, Ollama, LM Studio, ComfyUI) and shows them in the Catalog.
- **Watch screen.** Follow what agents are doing right now, request an approved desktop screenshot, and use **Stop** (takes effect after the current step).
- **Redesigned Android Mini companion (1.9.21, `versionCode` 21).** Dark home with built-in agents and Team bots together, Agents/Watch/Tools tabs, full-screen chat with agent switcher, `+` menu, image cards, and approvals pinned above the composer.

### Earlier in v1.9.20

- **Redesigned Agents and AI layout.** Chat is now the main view with an agent sidebar, inline approvals, an Agent details drawer, and a dedicated **AI setup** page (**This PC**, **Free cloud AI**, **Rented GPU jobs**, **Servers & other computers**).
- **Plain-language images & video with local-first routing.** Ask any normal agent (including the built-in Workspace Assistant) for an image. OSminiAI checks installed local models, saved workflows, ComfyUI workflows already on this PC (read-only), and free online services first, and shows an in-chat choice card before any paid approval.
- **ComfyUI workflow discovery & auto-start.** Finds saved workflows in `user/default/workflows` and nearby setup/workflow folders, auto-starts Windows Portable / Git+venv ComfyUI when closed, converts standard editor-format workflows via `/object_info`, and hands off GPU memory cleanly on small cards.
- **Current limits (up front):** Online image/video services are tested against stand-ins only; online video is paid only; ComfyUI Desktop is used if already open (not auto-started); local chat pauses during local image/video work on <=12 GB GPUs; catalog image/video models are not yet tested on real hardware; no macOS build yet.

## Earlier in v1.9.18

- **Linux desktop app (x86_64 and ARM64).** Linux downloads now include `osminiai-desktop` for a native dashboard window, floating Mini companion with speech bubble, system tray menu, Start menu / autostart entries (`osminiai setup --shortcut --autostart`), and polished dark-mode dropdowns. Updating from v1.9.17 automatically brings `osminiai-desktop` onto graphical Linux desktops (and still falls back cleanly when no display is running).
- **Linux Mini voice.** Mini can speak replies aloud on Linux (x86_64 and ARM64) using local Kokoro ONNX voice setup (`kokoro-v1.0.int8.onnx` with pinned ONNX Runtime, set up automatically or with `osminiai setup --voice`), playing synthesized WAV audio via `aplay` and falling back to system speech (`espeak-ng`, `espeak`, or `spd-say`) when needed.
- **Desktop control on Linux (X11 and Wayland) and Windows.** Opt-in, approval-gated screenshot, click, type, key, and scroll actions now work on Linux (X11 and Wayland) as well as Windows, and turning them off immediately revokes pending and active approvals. Windows and Linux X11 support window listing and focus. On Wayland, screenshots use `xdg-desktop-portal` Screenshot; Wayland input is **experimental** (requires an `xdg-desktop-portal` RemoteDesktop backend and one-time user consent; first-character warmup/compositor behavior can vary) and **global window listing and focus are not available on Wayland** (except under Sway).
- **Sign in to websites from Host settings (Keep logins).** Even on a headless server or PC, you can sign in to a website directly from **Host settings** through a live streamed OSminiBrowser view and keep that login session for later tasks. Only you can open it, keystrokes and cookies stay in memory and are never logged, and it closes automatically after 5 minutes of inactivity.
- **Android Mini companion 1.9.18 (`versionCode` 18).** Attach and download general files (not just photos, up to 8 MB per upload; programs and scripts are blocked), review and decide waiting approvals, and start or stop agents right from your phone after tapping Confirm. A new host-side **Phone / Pairing** toggle (`phone_control`, off by default; CLI `osminiai host phone-control allow|revoke`) lets you allow or block phone approvals and agent controls. The release APK is built and signed with the pinned Mini release key by `.github/workflows/release.yml`.
- **Use your own computer as a server, server links, and remote Blender rendering.** Set up a spare PC as an always-on server (`osminiai servers setup`), link computers privately over Tailscale to send, pull, sync, or back up files with resume and SHA-256 checks, and optionally route `.blend` renders to a linked PC that has Blender (`osminiai servers allow-render on`, off by default). Startup also repairs older unmodified Free AI Stack and skill files after updates while leaving your edits untouched.
- **More reliable local AI summaries.** Background local AI summaries now run one at a time and only inside the long-lived server, preventing stalls and errors on backends like Ollama.
- **ComfyUI on Linux CPU.** OSminiAI ships no image-generation skill. We verified that a user-made skill can drive a ComfyUI the user runs on Linux CPU.

## What's new in v1.9.17

- **Linux ARM64.** The download for Ubuntu 24.04 or newer now includes the bundled OSminiBrowser and VROOOM, just like Linux x86_64. Cloud server setup installs the whole release folder on both platforms.
- **CPU rendering.** Linux computers without a graphics card now use VROOOM when usable and SwiftShader otherwise. You can still choose the renderer.

## What's new in v1.9.16

- **Save, Download and Send.** Save a copy of a chat, a Team message, a workspace file or a run result, download it, or send it to another agent, Team chat or a paired device. If a file name looks like it holds passwords or keys, you get one warning and can still continue.
- **Agents can suggest new agents.** An in-app agent can propose a new agent. Nothing is created until you approve it in the Agents tab. A new agent starts read-only, with no schedules.
- **Recommend a model.** In Agents, describe the task and click **Recommend a model**. It asks whether the work is private and keeps private or unsure work on this computer.
- **Updates.** On Windows, an update waits for the old program to close and starts again with the same home and settings. An update replaces the files that ship with the release and keeps your own data and edited skills.
- **Cloud GPU jobs.** The switchboard no longer sends requests to Modal. Rented chat or picture-to-3D runs only as one job that you approve in **Free AI Stack > Cloud GPU jobs**, with a cost and time limit. This has been tested with a stand-in for Modal, not with a real Modal job started from the app.
- **Free cloud server.** A guided setup can put the switchboard and chosen agents on a free cloud server, so they can keep working when your PC is off. It has been tested on a pretend server, not on a real Oracle server.
- **Plainer setup.** The setup message and guides use everyday words and set up one part at a time.
- **Narrow screens.** The Team page now fits on a narrow window.
- **Linux ARM64.** There is a Linux ARM64 download for Ubuntu 24.04 or newer.
- Mini Android 1.9.9 remains the latest companion app.

## What's new in v1.9.15

- **Team context box.** Owners can preview and share a context box with bots: a pinned note, Team updates and recent file changes. Bots can search selected folders for snippets. Sharing is off by default.
- **Agent guide.** [docs/agents.md](docs/agents.md) explains when and how an AI agent should use each capability. Detail pages cover workspaces, automation, Team and setup.
- Mini Android 1.9.9 remains the latest companion app.

## What's new in v1.9.14

- **Automatic wake setup with owner approval.** Remote bots can register their own public HTTPS webhook with `osminiai team wake register`. The Team dashboard shows the full destination and keeps Approve/Reject together, even for long addresses. Approval activates and tests the wake; a changed request must be reviewed again before it can be approved.
- **Private Windows credentials from creation.** Wake secrets and Team credential staging files are created with protected owner/SYSTEM-only ACLs before any secret is written, including non-elevated saves. Existing Team credentials directories, connection files, and replacement backups are also secured.
- **Safer Team connections.** Joining or connecting to a different hub requires `--replace` and saves a private backup of the previous connection. Wake status and a copyable setup prompt are available in the dashboard and Team commands.
- **Windows remote feed port.** On Windows the remote feed now takes its port exclusively; if another program already uses it, OSminiAI picks a free port instead of sharing it.
- Version 1.9.13 was never published; its changes ship in 1.9.14.
- Mini Android 1.9.9 remains the latest companion app.

## What's new in v1.9.12

- **Windows updates no longer fail on locked files.** Files in use are moved aside under unique backup names, and if a file is still locked a hidden helper finishes the update after OSminiAI closes. The desktop app and the command-line program are each updated with their own file.
- **The real OSminiBrowser on Windows.** The Windows download now ships Joe's own Windows OSminiBrowser build (earlier Windows zips carried the Linux browser), the Linux download keeps the Linux OSminiBrowser and VROOOM, and a check stops the release if an archive has the wrong one.
- Mini Android 1.9.9 remains the latest companion app.

## What's new in v1.9.11

- **Agents can use tools on your PC.** Workspace agents get a tool-calling loop with a per-agent PC Access setting: Off, Read-only (the default), Ask (you approve or deny each change with an inline Approve/Deny card), or Auto (up to 8 tool steps per turn, with a workspace snapshot saved before anything is changed).
- **Workspace, Team, and system tools.** Agents can list, search, read, write, append, and delete files in `workspace/files`, read and post to Team chat, check system info, fetch web pages (not for `local-private`), create snapshots, and run native commands, skills, and adapters within their access level.
- **Easier agent setup.** Four one-click presets (PC Setup & Ops, Workspace Director, Fast Helper, Local Private), a PC Access dropdown with hints, collapsible tool-step pills, starter prompt chips, and clearer router and provider error messages.
- Mini Android 1.9.9 remains the latest companion app.

## What's new in v1.9.10

- **Free AI Stack router starts by itself.** On launch, OSminiAI silently starts the local Free AI Stack router on port 4000 when a configured stack is found (no console window on Windows). Set `OSMINIAI_AUTOSTART_FREE_STACK=0` to opt out, or use the new **Start Router** button in the Free AI Stack panel.
- **Model dropdown for Agents.** Pick a Free AI Stack model (`reason-fast`, `reason-smart`, `reason-deep`, `local-private`) or a detected Ollama model, or enter a custom name. Agents saved with the retired rental choice still load; choose a different model before chatting.
- **More reliable agent keys.** Agents look for `LITELLM_MASTER_KEY` in `.env` files in several Free AI Stack locations and handle files saved with a UTF-8 byte-order mark.
- **Faster router failover.** The bundled `litellm_config.yaml` uses latency-based routing, a 35-second timeout, 3 retries, a 300-second cooldown, and an 8-second timeout on NVIDIA NIM lanes. `local-private` still stays off the cloud.
- Mini Android 1.9.9 remains the latest companion app.

## What's new in v1.9.9

- **Free AI Stack & free-model workspace agents.** The `free-ai-stack/` kit includes a local switchboard on port 4000, Ollama/ComfyUI detection, free cloud AI, setup skills and workspace chat with file context. The switchboard has no Modal route. For rented chat or picture to 3D, the owner approves one job at a time in **OSminiAI > Free AI Stack > Cloud GPU jobs**.
- **Headless browser & WebGL QA upgrades.** `headless_browser_interact` adds CDP Fetch network overrides, `--timeout-ms` >30 s propagation, stale named-tab recovery, `wait_enabled` clicks, host screenshot paths, and generic resumable `localStorage` / `--init-script` / `fast-webgl` QA helpers.
- **Reliability & diagnostics.** `adapters run` logs redacted errors and backs off on instant-failure bursts; `team wake set` supports `--command-json` / `--args-file` / `--command-file` and surfaces HTTP 4xx/5xx error details; `osminiai doctor` and Pair Phone warn on Windows Public Wi-Fi firewall blocks for port 7429; and Mini Android 1.9.9 fixes header title contrast on dark backgrounds.

## What's new in v1.9.8

- **Mini phone connects on Wi-Fi by itself.** After you pair once with the QR code, Mini finds your PC on the same Wi-Fi, even if the PC's address changes.
- **Built-in Tailscale (optional).** Turn on the built-in Tailscale switch in Team → Pair phone and in Mini, then sign in through the browser. Mini can then reach your PC from anywhere, and no separate Tailscale app is needed.
- **One-time reinstall of Mini.** The Mini app 1.9.8 uses a new signing key. If you have an older Mini installed, uninstall it once, install 1.9.8, and scan the QR code again.

## What's new in v1.8.9

- **Mini shows and speaks the full Team reply.** Her bubble and her voice now use the whole reply instead of a short summary, with the same cleanup (code blocks dropped, link labels kept). The bubble grows to fit, up to 8 lines, then pages through the rest while she speaks. It stays up until she finishes speaking, or, when muted, for a reading time based on the length. Very long replies stop at about 4,000 characters and end with "…full message in Team".

## What's new in v1.8.8

- **Mini speaks Team replies in her promo voice.** New replies and updates show as short summaries with picture previews, and Mini can say them aloud in the voice from the promo video. The small voice model (about 100 MB) downloads the first time speech is on. Pick **Mini voice** or **Windows voice** in settings, and use **Voice off** to mute.
- **Message bots from Mini.** Click Mini or use the dashboard picker to message bots and local runs, see unread replies and open full cards.
- **One-button Add agent.** **Team → Add agent** creates a reusable join code, and joining checks the connection for you.
- **Disclaimer:** Mini's promo voice needs the [Microsoft Visual C++ Redistributable (x64)](https://aka.ms/vs/17/release/vc_redist.x64.exe). Without it, Mini uses the Windows voice.

## What's new in v1.8.7

- **Opt-in usage log.** `osminiai usage on` keeps a local record of what you ran, how long it took and whether it failed, plus your own workarounds and ideas, and `osminiai usage summary` totals it. It is off by default, includes short diagnostics for failed adapters, and nothing is uploaded. See [Usage log](#usage-log-opt-in).

## What's new in v1.8.5

- **Agents menu.** **Desktop Mini → Agents** shows who is reporting and what your coding sessions are doing, starts detected coders in the background with their output and a Stop button, and can narrate a session.
- **Install and Sign in buttons.** Install a supported coding tool and sign in to Codex, Claude, Gemini or OpenCode from the dashboard. One click opens one sign-in tab.
- **Work outside the workspace, when you allow it.** Writable project folders, human approvals, Git and copy checkpoints with undo, per-command rules, background commands, scheduled tasks, named secrets, file locks, browser login retention, direct downloads, Windows desktop tools and private-network MCP. These are off until you turn them on.
- **Longer command time.** Foreground commands now get 10 minutes by default and background commands run until they finish or you stop them.
- **Windows fixes.** Gemini sign-in, git checkpoints, kept logins, Host settings and Notepad typing work, and helpers no longer flash console windows.

## What's new in v1.8.4

- **Remote Agent Feed over Tailscale, LAN or the internet.** Under **Connect Any Agent**, the opt-in **Remote Agent Feed (Tailscale / LAN)** opens a separate listener (default port 7429) that by default only serves companion status reads, reports and clears, and requires a Bearer token. It is off by default.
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
- **Automatic CPU rendering on Linux.** Without a graphics card, OSminiAI uses VROOOM when usable and SwiftShader otherwise. With a graphics card, CPU rendering keeps SwiftShader. Windows keeps its existing behavior. To override `auto`, use `--cpu-renderer swiftshader|vrooom|auto`, `cpu_renderer` in JSON/MCP browser calls, or `OSMINIAI_CPU_RENDERER`.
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
- **Desktop Mini on Windows and Linux**: an animated companion floats on the desktop, shows live status, and can open the dashboard or quit OSminiAI.
- **Safe automatic updates**: when you open the dashboard, OSminiAI can check for a newer version, confirm the download with SHA-256, install it, and restart.
- **AI suite in v1.6.0**: compact page maps, picture checks, one-click skill recording, optional Mini approvals, and optional local Ollama help.
- **AI-Native Headless Speed Mode in v1.6.1**: `--ai-fast` keeps a cached browser profile, skips human-only page bloat, and can wait until the picture actually stops changing.
- **Auto-Detect and Live-Tab Speed Engine in v1.7.1**: OSminiAI learns the fastest browser settings per site, keeps named live tabs open between shots, waits for a stable frame with a fast in-page hash, and can keep a warm background browser daemon for plain CLI calls.

## Quick start

1. Download the v1.9.22 build for your computer from the links above and unpack it.
2. Open the visual dashboard:
   - **Windows:** double-click `OSminiAI-Desktop.exe` for a native desktop window with no console and no browser tab. If you double-click `osminiai.exe` and `OSminiAI-Desktop.exe` is beside it, OSminiAI opens that desktop window and exits. Desktop Mini still appears with a system tray icon.
   - **Linux (x86_64 and ARM64):** run `./osminiai-desktop` (or launch OSminiAI from your application menu after `osminiai setup --shortcut`) for the native desktop window, floating Desktop Mini, and system tray icon. Or run `./osminiai` / `osminiai ui` (which opens the dashboard window or falls back cleanly to your browser when no desktop display is running).
3. Developers and scripts can still use the command line. For a short self-check, run:

```bash
osminiai demo
```

On Windows PowerShell:

```powershell
.\osminiai.exe demo
```

4. To connect an AI app, start the MCP server with `osminiai mcp` (see [MCP](#mcp) below). Command-line tools such as `osminiai serve`, `osminiai vfs`, and `osminiai skills` stay available.

The v1.9.22 downloads are not digitally signed yet, so your computer may show a warning. You can check your download against `SHA256SUMS.txt`.

## Agents and Team

### Set up an agent

Open **Overview → Desktop Mini → Agents** or visit `/ui#agents`. Each tool has a status and a line explaining what you can do with it. Checks run in the background, are cached for a minute and never send a prompt. **Ready** means the account check succeeded. Providers can still require credits or a subscription. For tools without an account check, finish setup in the CLI.

- **Not installed** means Mini could not find a usable CLI. A saved folder or desktop app can remain without it. Use **Install** or **Set up**. Antigravity needs `agy`. A Grok folder alone does not install the CLI.
- **Needs sign-in** opens the tool's own login when you click **Sign in**. If Mini couldn't confirm your account, it explains why. GitHub Copilot requires a subscription. Its check looks for a token in the environment and never spends a prompt.
- **Start server** starts the local service for Ollama or LM Studio. If there is no model, download one first. Ollama also powers **Optional local AI** for snapshot names and summaries. Check that its configured model is installed.
- Choose a launchable agent, enter a task and click **Start**. Follow its output under **Background runs**. The **Team** page has a separate card for each run. Sending another instruction can use model credits. It runs as the next turn in that conversation after the current step. Mini uses the run's own session ID. If it cannot resume safely, the card explains why. Restarting the dashboard archives these messages and detaches the run.

### Add an agent and chat from Mini

1. Open **Team → Add agent**, enter a name and click **Add agent**. This starts the Remote Agent Feed if needed, without requesting port forwarding, and reuses the existing Team token. You can also run `osminiai team invite --bot "Helper"` beside the running dashboard.
2. Copy the join command or the complete agent instructions to the trusted machine. **Anyone with the code can post as any bot and collect its messages.** The code contains the shared credential. Keep it out of logs and shell history with `osminiai team join --code-stdin`. Paste the code alone on the next line.
3. Join checks the listed addresses without collecting messages. The order is Tailscale, LAN, then loopback. Plain HTTP on a LAN exposes credentials to network observers. For Tailscale addresses, join can also try HTTP proxies from HTTPS_PROXY, HTTP_PROXY and ALL_PROXY, then userspace tailscaled on port 1055. Use only trusted proxies. Override with `--proxy` or change the saved name with `--bot`. Because the saved Team connection is shared by all bots running under the same computer user (unless `--home` is passed), `team join` refuses if a connection to a different hub is already saved; rejoining the same hub (including after rotating its token, or from another bot on the same hub) works with no extra flag and keeps the existing saved address when it still works. To switch every bot for this computer user to a different hub on purpose, pass `--replace`, which backs up the previous `connection.json` to a unique private `0600` file beside it first.
4. Click Mini on Windows or **Message an agent** in Overview. Use the arrow keys and Enter to choose a bot or local run. Enter sends, Shift+Enter adds a line, and Escape goes back or closes. **Open full card** shows the conversation in Team. Click a picture to enlarge it and click again or press Escape to close. Drag Mini to move it and right-click to open the dashboard or change settings.

With **Talking Summary** on, Mini shows short summaries of new replies and updates, with up to two pictures. The full text stays on the card. **Speak Team replies** adds system speech for unmuted bots. Both settings default on. Ordinary updates are limited to one per bot per minute. Speech uses Windows System.Speech, macOS say, or an available Linux eSpeak or Speech Dispatcher command. Invocations append the summary to `team/speech.log` under the OSminiAI home. Use `OSMINIAI_TTS=log` to test silently or `OSMINIAI_TTS=off` to disable playback.

### Connect a machine manually

1. On the receiving computer open **Team** or `/ui#team`. Enable **Remote Agent Feed** and create a Team token. The listener starts off. Enabling it listens on all IPv4 interfaces by default. Set `OSMINIAI_FEED_BIND=127.0.0.1` before starting the dashboard for local testing. The address picker chooses the connect and reply address only.
2. Choose localhost for this computer, LAN on a trusted network, or Tailscale for an encrypted connection. Keep port forwarding off. Plain HTTP exposes messages and credentials to anyone who can observe the connection.
3. Copy the connect command to the other machine. Use the **Team token**. Anyone with it can post as any bot, read and archive external conversations, export attachments, restore history and permanently purge external archive records. It cannot access companion reports, MCP, the dashboard, local runs or wake settings. **Regenerate** replaces it for every sender. **Revoke** disconnects them. Keep the dashboard bound to loopback and the full feed token private.

Replace angle-bracket placeholders in the examples. To avoid saving a token in shell history, use `--token-stdin` and supply one line through stdin. The connect command saves per-user settings in a private directory with file mode 0600 on Unix. It does not contact the receiver. Like `team join`, `team connect` refuses to overwrite an existing saved connection to a different hub unless you pass `--replace` (which keeps a unique `0600` backup of the previous connection file beside it); updating the same hub (such as with a rotated token) needs no extra flag.

```sh
osminiai team connect "http://<address>:<port>" --token-stdin
osminiai team post --bot "<name>" --doing "Checking the build" --using-osminiai yes --link "https://example.org/" --link "<local-image-path>" --strict
osminiai team inbox --bot "<name>" --wait=30
osminiai team post --bot "<name>" --reply-to "<message-id>" --doing "Build passed"
```

Set `OSMINIAI_BOT` to omit `--bot`. Override saved settings with `OSMINIAI_TEAM_URL`, `OSMINIAI_TEAM_TOKEN` and `OSMINIAI_TEAM_PROXY`. To save an HTTP proxy add `--proxy "http://<proxy-host>:<port>"` when connecting. Only use a trusted proxy.

Posts and inbox reads make no model calls. A post makes one request with up to 12 links and files, 8 MiB of files total. Only HTTP and HTTPS links open in a browser. Common raster images appear inline. Save other attachments only if you trust the sender. Files are transferred as supplied, so check their contents before posting. With usage logging enabled, a post includes today's date, command count, failures and elapsed command time for that bot. No command text is attached.

Since v1.9.0 a successful post prints its ID, timestamp and destination. Failed posts exit nonzero even without `--strict`. Use `--json` for machine-readable receipts. Temporary failures retry and then queue the post in the local outbox; check `osminiai team outbox list --json`. For a best-effort progress line in Bash, set `OSMINIAI_BOT` first and use this wrapper.

```bash
osminiai team post --doing "Running tests" >/dev/null 2>&1 || :
```

In PowerShell the wrapper also preserves the calling script's previous native exit code.

```powershell
& { $previous = $LASTEXITCODE; try { osminiai team post --doing 'Running tests' *> $null } catch {} finally { $global:LASTEXITCODE = $previous } }
```

Type a message on an external bot card. It stays pending until the bot checks its inbox. `team inbox` returns a JSON array with IDs and marks those messages delivered. `--wait` holds the connection for up to 30 seconds, or choose up to 120 seconds with `--wait=SECONDS`. Reply with the same bot name and the message ID. The receiver keeps up to 128 agents, 128 posts, 64 MiB of attachments and 256 messages with up to eight recent replies each under its OSminiAI home. Old results expire. Pending messages are protected, so collect them to make room if the inbox fills.

### Wake a cloud bot through its webhook

A joined remote bot can register its own public HTTPS webhook using its saved Team connection, and the owner approves it with one click in OSminiAI:

```sh
osminiai team wake register --bot "<name>" --url "https://example.org/wake" --sign stripe --json
osminiai team wake register --json
osminiai team wake register --test --json
```

`team wake register --url ...` stores the webhook as a pending request (`waiting_approval`). If `--secret-file` is omitted, the host generates a random signing secret once, and the CLI saves it to `--save-secret FILE` (or a private `0600` file under `<OSMINIAI_HOME>/team-client/`) and prints only the file path. On the host dashboard's **Team** tab, click **Approve** next to the pending destination to activate it and run an automatic test (or **Reject** to discard it). Each pending request has a unique ID tied to the bot, destination URL, and signing settings that were rendered on screen: if the bot changes or replaces its request before you click, the dashboard refuses the stale decision (`This request changed, please check it again`) without changing anything and immediately refreshes to show the current request. Existing wakes stay active until a replacement is approved. Remote registration accepts public `https://` URLs only (no private, loopback, or link-local addresses, and no redirects).

Without `--url`, `osminiai team wake register` checks the bot's wake status (`--test` asks the host to test an already-approved wake, at most once every 10 seconds). States are `ready` (exit 0), `waiting_approval` (exit 2), `not_set_up` (exit 3), and `test_failed` (exit 4); errors exit 1. Registering with `--url` exits 0 once the request is recorded (unless `--test` is also passed and not ready). Both `osminiai team join` and `osminiai team route --bot <name> --json` include the bot's wake status and setup command when wake is not set up.

On the receiving computer you can also configure wakes directly under **Team → Add agent → When a message arrives → Wake by webhook**. Use the same name as the sender. Enter an HTTPS URL or a named URL secret and choose POST, PUT or PATCH. Mini saves a pasted URL as a named secret and hides it. Paste the matching secret, generate one to share privately with the agent, or use a named secret. Click **Save**, then **Test saved action**.

For a Grok Bot routine choose **Stripe signature**. The default header is `OSminiAI-Wake-Signature`. Each attempt sends `t=<unix>,v1=<hex>` using HMAC-SHA256 over the timestamp, a period and the exact JSON bytes. Verify the signature and timestamp before processing, deduplicate by `Idempotency-Key` and return a 2xx response within six seconds. Stripe mode requires HTTPS except on loopback.

```sh
osminiai team wake set --bot "Helper" --url "https://example.org/wake" --secret-file - --sign stripe
```

Use a file path instead of `-` to read the secret from disk. This also works with `--auth hmac` or `--auth bearer`. For a sensitive URL use the named-secret commands below to keep it out of shell history. Supply each secret value on stdin to the corresponding command. Use the same OSminiAI home as the running dashboard.

```sh
osminiai host secret <url-name> wake "<name>" url
osminiai host secret <key-name> wake "<name>" auth
osminiai team wake set --bot "<name>" --url-secret <url-name> --method POST --auth hmac --secret <key-name>
osminiai team wake show --bot "<name>"
```

For a public URL without credentials you can also use `--url`. Authentication is optional. Choose `--auth bearer`, `--auth header --header <name>` or `--auth hmac` with `--secret <key-name>`. HMAC uses the exact JSON body bytes and sends `sha256=<hex>` in `X-OSminiAI-Signature` unless you override `--header`. Redirects are disabled.

The JSON body contains `bot`, `message_id`, `route_outputs`, `text` and `reply_url`, plus `route_rule` while routing is on. Choose a connect address the bot can reach before enabling the wake. The bot can call `team inbox` and `team post --reply-to`, or POST JSON with `bot`, `doing` and `reply_to` directly to `reply_url` with `Authorization: Bearer <team-token>` using its existing credential. The wake contains no Team credential.

### Run a local script when a message arrives

Choose **Run command** and put the executable and each argument on separate lines. Use trusted absolute paths. The command runs as your user and receives the same JSON on standard input. Parse it as data. Never evaluate message text as code. Keep secrets out of arguments. For the CLI, put `--command` last.

```sh
osminiai team wake set --bot "<name>" --command "<interpreter-path>" "<script-path>"
osminiai team wake test --bot "<name>"
osminiai team wake clear --bot "<name>"
```

For complex arguments, use `--command-json` with a string array such as `["pwsh","-File","wake script.ps1"]` or an object such as `{"command":"pwsh","args":["-File","wake script.ps1"]}`. To avoid shell quoting, save either form in a UTF-8 file and use `--args-file wake.json` (alias `--command-file`). A plain text file also works. Put the executable first and each argument on its own line. Blank lines are skipped and quotes are literal. Use JSON for empty arguments.

The receiving app must be running. Saving never sends a test. **Test saved action** or `team wake test` fires the saved action once with test data. **Nothing** or `clear` disables it. Remove unused secrets separately with `osminiai host remove-secret <name>`.

Wakes run inside the receiver without polling or model calls. **Woken** means the action succeeded. Delivery still depends on an inbox read or reply. Each attempt times out after eight seconds. Failures retry after four and sixteen seconds while pending. Scheduled retries survive restart. If interrupted mid-attempt, Mini reports uncertain delivery and skips replay. Deduplicate retries by `message_id`, also sent as the HTTP `Idempotency-Key`, since a timed-out request may already have reached the bot.

## Usage log (opt-in)

Logging starts disabled. Enable it to save local daily JSONL files under
`<dir>/<bot>/YYYY-MM-DD.jsonl`. Team posts share daily totals only. Automatic entries include
command names, time and exit status. Failed adapter calls also include a single-line error of up to 800 characters, which can include child stderr. Redaction is best effort. Keep secrets out of diagnostics.

Five consecutive failures under 20 ms each within 30 seconds pause that adapter for two seconds. Further instant failures double the cooldown up to 30 seconds. Retry after the indicated wait. Success or a slower failure clears the streak. Even with usage logging off, the breaker stores recent streaks and redacted errors locally in `<home>/adapter_backoff.json`.
Manual text is redacted and capped at 2,000 characters per field. Keep secrets
out of notes and bot names.

```sh
osminiai usage on --bot builder --dir ./usage
osminiai usage status --json
osminiai usage log --task compile --status ok --duration-ms 850 --retries 1
osminiai usage idea "Cache build inputs"
osminiai usage off
osminiai usage summary --bot builder --since 2026-01-01 --json
```

Settings live in `usage-log.json` in the OSminiAI home. Set
`OSMINIAI_USAGE_LOG=1` or `0` to override logging for a process.
`OSMINIAI_BOT` and `OSMINIAI_USAGE_DIR` override saved write destinations.
Summary reads all bots by default and prefers the saved directory over
the environment. Turning logging off preserves existing files.

## Visual dashboard

OSminiAI includes a local web dashboard inside the same program. No extra app, Electron window, or internet connection is required.

On Windows, double-click `OSminiAI-Desktop.exe`. On Linux, launch `osminiai-desktop` (or run `osminiai`):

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

## Desktop Mini (Windows and Linux)

When you start OSminiAI on Windows (`OSminiAI-Desktop.exe` or `osminiai ui`) or on a graphical Linux desktop (`osminiai-desktop` on x86_64 and ARM64), an animated Desktop Mini companion appears on your desktop alongside the native dashboard window and a system tray icon. Clicking Mini or choosing **Open Dashboard** focuses that window instead of opening a browser tab. On headless Linux machines without a display, `osminiai` and `osminiai ui` fall back cleanly without needing a desktop window.

Mini stays gently animated while OSminiAI is ready: she breathes, her hair and arms sway a little, the glowing cube floats, and she blinks. When OSminiAI is busy with a request, skill, or job, the cube moves more and a small status bubble shows what she is doing.

You can:

- **Drag** Mini anywhere on the desktop. OSminiAI remembers where you left her.
- **Click** Mini to focus the native `OSminiAI` desktop window, or to open the dashboard at `http://127.0.0.1:7777/ui` when you started the browser preview.
- **Right-click** Mini, or use the OSminiAI icon in the system tray (Windows tray or Linux StatusNotifier tray), to open a menu with live status, **Open Dashboard**, **Show/Hide Mini**, **Talking Summary** / status bubble controls, update controls, and **Quit OSminiAI**.
- Run `osminiai setup --shortcut --autostart` on Windows or Linux to create Start menu / application menu shortcuts and autostart entries.

The tray icon stays visible even if Mini is hidden, so you can bring her back or quit. **Quit OSminiAI** stops the local server, removes the tray icon, and closes Mini.

To start without Mini:

```powershell
.\osminiai.exe ui --no-mini
.\osminiai.exe --no-mini
```

You can also set `OSMINIAI_NO_MINI=1`. Headless commands such as `osminiai mcp`, `osminiai serve`, `osminiai demo`, `osminiai vfs`, `osminiai skills`, and `osminiai tools` never open Mini or a tray icon, so scripts and AI apps stay in the background.

On the dashboard, use **Hide Mini** / **Show Mini** and **Stop OSminiAI**. Those controls stay on this computer.

### Mini voice

In Desktop Mini settings, choose **Mini voice** (default) or **Windows voice** / **System voice**.
With Talking Summary and Speak Team replies enabled, Windows x64 and Linux (x86_64 and ARM64) fetch the
Kokoro-82M int8 model and matching ONNX Runtime in the background (or ahead of time via `osminiai setup --voice`, stored under `models/kokoro/` in OSminiAI home).
Speech is synthesized locally in British English. On Linux, Mini plays audio through `aplay` (working with PulseAudio, PipeWire, and ALSA) and falls back to system speech (`espeak-ng`, `espeak`, or `spd-say`) if local synthesis is unavailable. On Windows, Windows speech covers setup or failure. Muting leaves the bubble visible. The choice persists as
`voice_engine` (`mini` or `windows`) in `companion.json`.

**Disclaimer (Windows):** Mini's promo voice needs the [Microsoft Visual C++ Redistributable (x64)](https://aka.ms/vs/17/release/vc_redist.x64.exe). Without it, Mini simply uses the Windows voice.

For local testing or other platforms, put
`kokoro-v1.0.int8.onnx` in `models/kokoro/` and set `OSMINIAI_ORT_DYLIB` to
the runtime library path if needed. `OSMINIAI_TTS=log` skips downloads and playback.
Add `OSMINIAI_TTS_SYNTH=1` to test synthesis with installed files. See
`team/voice.log` for engine decisions. For a standalone WAV, also set
`OSMINIAI_KOKORO_MODEL` and `OSMINIAI_WAV_OUT` to file paths and run
`cargo test --lib promo_wav -- --ignored`. See [third-party notices](THIRD_PARTY_NOTICES).

## Automatic updates

When you open the dashboard by double-clicking OSminiAI, or by running `osminiai` / `osminiai ui`, the program waits until the dashboard is up and then checks GitHub for a newer published release. The check uses a short timeout, so a missing internet connection does not slow startup.

If a newer version is found and **Auto-update** is on (the default), OSminiAI:

1. Downloads the matching file for your computer (`osminiai-vX.Y.Z-win64.zip` on Windows, `osminiai-vX.Y.Z-linux-x86_64.tar.gz` or `osminiai-vX.Y.Z-linux-arm64.tar.gz` on Linux) and `SHA256SUMS.txt`
2. Checks that the download matches the SHA-256 fingerprint in `SHA256SUMS.txt`
3. Installs the new program in place (including `osminiai-desktop` automatically on graphical Linux desktops when updating from v1.9.17)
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

Default data directory: `$OSMINIAI_HOME` or `./.osminiai`. `osminiai host` also checks the running app's home first; see [Writable projects and host commands](#writable-projects-and-host-commands).

## Build from source

Rust 1.92 or newer is required.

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

The Linux scripts write `dist/releases/osminiai-vX.Y.Z-linux-x86_64.tar.gz` (and `osminiai-vX.Y.Z-linux-arm64.tar.gz` via `scripts/package-release-arm64.sh`) and, when `x86_64-w64-mingw32-gcc` plus the `x86_64-pc-windows-gnu` target are available, `dist/releases/osminiai-vX.Y.Z-win64.zip`. The Linux archives contain both `osminiai` and `osminiai-desktop`. The Windows zip contains both `osminiai.exe` and `OSminiAI-Desktop.exe`. Each archive also contains the built-in Tailscale helper (`osminiai-tailnet` or `osminiai-tailnet.exe`) next to the program, plus `README.md`, `BENCHMARKS.md`, `LICENSE`, `COMMERCIAL-LICENSE.md`, a sample `adapters.json`, the example `skills/` recipes, and the zero-secrets `free-ai-stack/` kit. Checksums are written to `dist/releases/SHA256SUMS.txt` and copied to `releases/`. Release builds (including the signed Android Mini APK) are packaged and published by `.github/workflows/release.yml`.

Release CI downloads the pinned OSminiBrowser runtime assets for Linux and Windows and the VROOOM renderer for Linux. For local packaging, set `OSMINIBROWSER_RUNTIME_DIR` for Linux and `OSMINIBROWSER_RUNTIME_DIR_WINDOWS` for Windows (including MinGW cross-builds). Each points directly to the folder containing the shell and its libraries. Unset inputs omit that platform’s browser. Validation requires Python 3.

For a manual Windows repackage, extract the ZIP into a clean staging folder, replace the entire `osminibrowser/` beside the CLI with the contents of `OSMINIBROWSER_RUNTIME_DIR_WINDOWS`, and create a fresh ZIP preserving the top-level folder. Run `python scripts/check-browser-payload.py windows dist/releases/osminiai-v*-win64.zip --required` in Bash before regenerating SHA256SUMS.txt and uploading. For Linux use the Linux input and `python3 scripts/check-browser-payload.py linux dist/releases/osminiai-v*-linux-x86_64.tar.gz --required`.

The bash script can also bundle the VROOOM Vulkan CPU renderer into the **Linux tarball only**. Set `VROOOM_ICD_DIR` to a directory containing the prebuilt ICD `libvulkan_vrooom.stripped.so` (or `libvulkan_vrooom.so`) and optionally its `vrooom_icd.json` (its `api_version` is reused; the default is `1.4.369`). The script stages `vrooom/` next to the binary with `libvulkan_vrooom.so` (the stripped file, copied under that name), a freshly generated `vrooom_icd.json` whose `library_path` is the relative `"./libvulkan_vrooom.so"`, and `LICENSE-VROOOM.txt` (from `VROOOM_LICENSE_FILE`, or a `LICENSE` / `LICENSE.txt` / `LICENSE-VROOOM.txt` file found alongside the ICD; packaging fails if no license is found). VROOOM is Apache-2.0. Without `VROOOM_ICD_DIR`, the script prints a note and the tarball ships without VROOOM (auto falls back to SwiftShader). The Windows zip never includes VROOOM — it is a Linux-only component — and CI performs no network downloads for it; bundling requires the prebuilt ICD to be provided through `VROOOM_ICD_DIR`.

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

For another machine, enable **Remote Agent Feed (Tailscale / LAN)** under **Connect Any Agent**. This opens a separate listener on all IPv4 interfaces (default port 7429, or an available port if busy). By default, only companion status reads, reports and clears are exposed. Use the displayed URL and Bearer token with `--url` and `--token`, or set `OSMINIAI_COMPANION_URL` and `OSMINIAI_TOKEN` for CLI commands and automatic progress reports. Prefer Tailscale for encryption. Plain LAN HTTP sends the token in cleartext.

The optional **Auto Port Forward** toggle asks your router to expose the listening port to the internet. It tries UPnP, then PCP, then NAT-PMP. Use the public URL shown in the dashboard because the router may assign a different port. Public commands use plain HTTP, so the token and messages travel unencrypted. Prefer Tailscale for encrypted access.

To relay accepted reports and clears from another serving instance, set `OSMINIAI_COMPANION_RELAY_URL` to the receiving Mini’s base URL and `OSMINIAI_TOKEN` to its token before starting the sending server.

The CLI tries `--url`, then `OSMINIAI_COMPANION_URL`, then `OSMINIAI_URL`, then the workspace discovery file (`OSMINIAI_HOME/desktop.json` if configured, followed by `./.osminiai/desktop.json`), then `~/.osminiai/desktop.json`. Set `OSMINIAI_USER_DIR` to replace the user-level directory. The server writes both files on startup and removes its own files on shutdown.

MCP clients can call `companion_say` with `message` and optional `agent`, `state`, and `ttl_secs`. HTTP MCP updates the serving instance directly. Stdio MCP discovers the running server like the CLI.

### Watch a coding agent

Open **Desktop Mini → Agents** or visit `/ui#agents` to see the last 20 distinct reporters, including expired reports. History lasts until restart. Mutes persist by agent name across computers reporting to this Mini. Clear removes a report. Start a detected coder or narrate a command in the background. Use **View output** to follow stdout and stderr or **Stop** to end the process tree. Logs remain in the OSminiAI user directory under `runs/<id>.log` and may contain sensitive output. Custom commands use shell-style quoting for arguments and run directly. **Connect another computer** copies Bash or PowerShell commands containing your feed token, so keep them private.

`osminiai companion watch` forwards short progress updates to Desktop Mini without making any LLM calls.

```bash
codex exec --json "Run the tests" | osminiai companion watch --agent Codex
osminiai companion watch --agent Codex -- codex exec --json "Run the tests"
osminiai companion watch --every 20 --file agent.jsonl
osminiai companion watch --sessions
```

With no source or `-`, watch reads stdin. It reads a file from the beginning and follows new lines across truncation and rotation. After `--`, it runs the command and passes through stdout, stderr and the exit code even when Mini is unreachable.

The Agents panel lists recently active Codex, Claude Code, Gemini CLI and OpenCode sessions. Enable **Narrate** per session or turn on **Auto-narrate new sessions** (off by default). Narration starts at the current end of the log. For headless use, `watch --sessions` narrates all live sessions until Ctrl-C. It uses the same discovery, `OSMINIAI_COMPANION_URL` and `OSMINIAI_TOKEN` settings. Use `--agent NAME` to override the displayed name.

In the local **Agents** panel, choose **Sign in** beside an installed CLI and finish in your browser. Mini displays recognized device codes and confirms sign-in. The panel checks for completion for up to three minutes. Remote and MCP clients cannot start this flow.

| CLI | Sign-in method | Status source |
| --- | --- | --- |
| Codex | Browser login | Login status and exit code |
| Claude | Default Claude account login | The CLI’s `loggedIn` flag |
| Gemini | Login with Google in the hidden interactive CLI | Presence of `~/.gemini/oauth_creds.json` |
| OpenCode | Choose OpenAI or GitHub Copilot before signing in | Credential count, with a credential file presence fallback |

Gemini and OpenCode use a hidden terminal (ConPTY on Windows). Changes to their prompts, workspace trust questions, or extra account choices can prevent automatic selection. File presence can indicate an expired session. OSminiAI never reads credential file contents. OpenCode uses the same private database as agent launches unless you set `OPENCODE_DB`.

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

See the [agent guide](docs/agents.md) for when and how an AI agent should use each capability.

Global flags: `--home <dir>`, `--session <id>`, `--memory-only`, `--no-mini`, `--no-update-check`.

## Browser QA and long runs

Use these options with `adapters run headless_browser_interact`. The JSON names work in both `--json` and MCP arguments. The CLI prints a result envelope whose `stdout` string contains the interaction JSON.

| CLI | JSON | Behavior |
| --- | --- | --- |
| `--console-log` | `console_log: true` | Return `console` and uncaught `page_errors`, including load events. |
| `--network-log` | `network_log: true` | Return `network.failed` for transport errors and HTTP status 400 or higher. Use `--network-log all` or JSON `"all"` for `network.requests` too. Explicit `true` and `false` are accepted. |
| `--chrome-args=--mute-audio` | `chrome_args` | Repeat the flag or supply a string or string array of allowed Chrome switches. |
| `--uncapped-fps` | `uncapped_fps: true` | Disable GPU vsync and frame rate limiting for [animation timing tests](docs/agent-automation.md#measure-animation-frame-rate). Off by default. |
| `--autoplay` | `autoplay: true` | Add `--autoplay-policy=no-user-gesture-required`. |
| `--max-ms 15000` | `max_ms: 15000` | Include launch time in the budget. Return status 0, completed steps, partial samples and `timed_out: true` at the cap, or `timed_out: false` on completion. Cancellation can close a live tab. An earlier `timeout_ms` remains an error. |
| `--timeout-ms 90000` | `timeout_ms: 90000` | Hard limit for the whole call, honored end to end: navigation, waits, screenshots and CDP commands all use it, with no hidden 30 s navigation cap. Without it the default stays 30,000 ms (navigation 30 s); if `max_ms` is given without `timeout_ms`, the default is raised to `max_ms` + 5 s so the clean cap always fires first. The browser daemon forward path (`--daemon`) keeps its HTTP request open for the larger of the two plus 30 s. |
| `--override-urls '*://example.com/app.js=local/app.js'` (repeatable, alias `--route`) | `override_urls` or `route` | Serve matching requests from a local file. See [Request overrides](#request-overrides). |
| `--output-host shots/home.png` (screenshot, dump_dom, pdf tools) | step field `output_host` | Write output to a host path inside an allowed folder. See [Host output paths](#host-output-paths). |

A call that times out, hits `max_ms`, errors or is cancelled (for example the MCP client or daemon caller disconnects) never leaves its named tab busy. Timeouts and cancellations discard the tab because its CDP connection may be mid-command; other errors release it. Either way the next call with the same `--tab` runs immediately instead of failing with "already in use" until the 5-minute idle expiry.

### Resumable browser QA

```sh
osminiai adapters run headless_browser_interact --preset fast-webgl \
  --url-param skip=1 --hook-js 'window.startedAt = performance.now()' \
  --track-events load,click --timeout-ms 90000 --max-ms 60000 \
  --storage-out qa/state.json --screenshot qa/frame.png \
  --steps '[{"action":"navigate","url":"https://example.com/"},{"action":"wait_enabled","text":"Start"},{"action":"click","selector":"button","wait_enabled":true}]'
```

Use `--storage-in qa/state.json` on the next segment. The JSON fields `state_in` and `state_out` read and write version 1 snapshots of localStorage and sessionStorage. Restore runs before page scripts on matching top-level origins. Use HTTP or HTTPS. A segment cap triggers a final export with up to two seconds of cleanup time if the page is responsive. A hard timeout still returns an error. Protect snapshots like credentials. For IndexedDB use the explicit storage steps below.

`init_script` and `hook_js` accept inline JavaScript or a script path. The CLI accepts `--init-script` or `--hook-js`. An array such as `"track_events":["load","click"]` exposes counts on `window.__osminiai_qa` for each document. The `fast-webgl` preset enables GPU and WebGL, requests reduced motion and waits for DOMContentLoaded by default. The browser already disables background throttling. `url_param` appends one encoded key=value pair to navigation URLs, preserving fragments. The page decides what the parameter does.

`wait_enabled` accepts a CSS selector or exact visible control text. It waits for a visible, enabled element that accepts pointer events. A click with `wait_enabled:true` uses the same check. A step timeout can shorten the call budget.

`--screenshot`, `screenshot_path` and `out_path` save a host screenshot at the end of a run or on an individual screenshot step. These and the storage paths accept `vfs://` for explicit session files. Host paths follow the rules below.

### Host output paths

`output` is always a path inside the session VFS. `output_host` is a host filesystem path. It must resolve inside one of these allowed folders:

- the session VFS workspace
- the process current working directory (relative `output_host` paths start here)
- a registered mount folder (`osminiai mounts add`)

Paths that use `..`, or that escape through a symlink, are rejected. Missing parent folders are created only inside an allowed folder. If you set both, both files are written. If you set only `output_host`, no default VFS file (such as `screenshot.png`) is written. Writes need the `vfs_write` capability and ask for approval when the approval gate is on.

In `headless_browser_interact`, set `output_host` on `screenshot`, `dump_dom` and `save_storage` steps. Each step result reports the written path as `output_host`, and the result lists them all in `host_outputs`. For `headless_browser_screenshot`, `headless_browser_dump_dom` and `headless_browser_pdf`, pass a call-level `output_host` (CLI `--output-host`). The adapter result envelope reports it in `host_outputs`.

```json
[
  {"action":"navigate","url":"https://example.com"},
  {"action":"screenshot","output":"shots/home.png","output_host":"/home/me/qa/home.png"},
  {"action":"dump_dom","output_host":"qa/home.html"}
]
```

### Request overrides

`routes`, `overrides` and `intercept` accept the same rules. Supply one of `path` or `body` per rule. Absolute paths and paths beginning with `./` read from allowed host folders. Use `--override` as another alias for `--route`. For inline responses use `--json` with an object like this.

```json
{"routes":[{"pattern":"*chunk*.js","body":"window.ready = true","content_type":"text/javascript","status":200,"headers":{"X-Probe":"1"}}]}
```

Use `prefix:`, `contains:` or `regex:` before a pattern for literal prefix, substring or regular expression matching. The first matching rule wins. Status defaults to 200 and inline bodies default to plain text.

`override_urls` (alias `route`) works like Playwright's `page.route`: requests whose URL matches a pattern are answered from a local file, so you can test unpushed JavaScript or CSS against a live site. Each `path` is a session VFS path or `mounts/<alias>/...` for a mounted host file. Use either shape:

```json
{"override_urls": [{"pattern": "*://example.com/app.js", "path": "local/app.js"}]}
{"route": {"*://example.com/app.js": "mounts/site/dist/app.js"}}
```

On the CLI, repeat `--override-urls pattern=path` (or `--route pattern=path`). The value is split at the last `=`. Patterns use CDP wildcards: `*` matches any run of characters, `?` matches one character, and `` escapes. Query strings are part of the URL, so end a pattern with `*` to match `app.js?v=123`.

Interception uses CDP Fetch (`Fetch.enable`, `Fetch.requestPaused`, `Fetch.fulfillRequest`). It is installed before the first navigation, so the document and early scripts can be overridden. By default matching requests get status 200, the file body, a content type from the file extension (`.js`, `.mjs`, `.css`, `.html`, `.json`, `.wasm`, `.svg`, images, fonts and media), `Cache-Control: no-store` and `Access-Control-Allow-Origin: *`. Other requests continue unchanged. `block_urls` still applies. Files are read again on every call and may be up to 32 MiB. The interact result includes `url_overrides` with the rules and the number of `hits`. Live tabs keep their interception between calls, so a matching request the page makes while no call is running waits until the next call answers it. A later call with different overrides updates it, and a call with none turns it off. Overrides also work with the screenshot, dump_dom, pdf, page_map and observe tools. Reading override files needs the `vfs_read` capability.

Logging defaults to off. Live tabs retain each log since its last requested return, including activity between calls. Each queue holds up to 2,000 entries. Watch for `console_truncated` or `network_truncated`. One-shot logs cover only the current call.

Chrome switches apply at launch. Repeat the same switches for a live tab or close the tabs or browser before changing them. Use a leading `--` and optional `=value` without line breaks. Use `--disable-gpu-vsync` and `--disable-frame-rate-limit` as bare switches. Other allowed names are `autoplay-policy`, `mute-audio`, `lang`, `accept-lang`, `window-size`, `force-device-scale-factor`, `disable-features`, `enable-features`, `disable-background-timer-throttling`, `disable-renderer-backgrounding`, `disable-backgrounding-occluded-windows`, `use-fake-ui-for-media-stream`, `use-fake-device-for-media-stream`, `disable-notifications`, `hide-scrollbars` and `force-prefers-reduced-motion`.

After navigating to the application, use steps such as these.

```json
[
  {"action":"save_storage","output":"state.json","origin":"https://example.com"},
  {"action":"sample","expression":"document.body.childElementCount","interval_ms":250,"duration_ms":10000,"count":40},
  {"action":"restore_storage","path":"state.json"}
]
```

`sample` evaluates immediately and returns `samples` as elapsed milliseconds and value pairs, plus `interval_ms` and actual `count`. Exceptions produce an error object for that sample. The interval defaults to 250 ms with a 10 ms minimum. Supply a positive count or duration or both. The first limit reached wins. Neither limit may imply more than 500 samples.

`save_storage` writes version 1 JSON in the session VFS (`output`), on the host (`output_host`), or both. Optional `origin` must match the page. Treat this file as sensitive. `restore_storage` accepts `output` as an alias for `path` and checks the saved origin before writing. It replaces local and session storage and the records in each saved IndexedDB store. Missing stores and their indexes are recreated. Other stores, databases and existing schemas remain in place. Close other database connections before schema upgrades. Results report the path and counts of keys, databases, records and unsupported value placeholders. Dates and binary values use tagged JSON. Unsupported values restore as null.

### Remote Windows headless job

Run the CLI directly from the job folder in PowerShell 7.3 or later with standard native argument passing. Do not start the desktop app. The global `--no-mini` flag prevents the desktop Mini companion from launching. The adapter already launches Chrome headlessly, so no browser window opens. Give the job its own `OSMINIAI_HOME`. Keep the steps in a single-quoted PowerShell string to preserve JSON double quotes.

```powershell
$env:OSMINIAI_HOME = Join-Path $PWD 'job-home'
$steps = '[{"action":"navigate","url":"https://example.com"},{"action":"dump_dom"}]'
osminiai.exe --no-mini adapters run headless_browser_interact --console-log --steps $steps > result.json
```

Copy `result.json` from the job folder back to the runner.

## MCP

### Resources, prompts and cooperative locks

Both MCP transports advertise tools, resources and prompts. Each tool includes read-only, destructive, idempotence and open-world hints. These describe possible effects and grant no permissions.

- Call `resources/list` with an optional `session` (default `default`), then pass a returned `uri` to `resources/read`. Resources require session read access and cover regular workspace files up to 1 MiB. Portable transfer path checks exclude symbolic and hard links, Git metadata and mounts. Listing scans the workspace without pagination. Results contain UTF-8 text or a base64 blob after literal secret filtering.
- Read the built-in reference with `resources/read` and `osminiai://guide`. Use `prompts/list` and `prompts/get` with `osminiai_guide`, `workspace-review`, `change-plan` or `skill-match` and an optional `arguments.goal`. Prompts return instructions without running tools.
- Local MCP clients sharing a home and session can call `lock_acquire` with e.g. `{"owner":"agent-7","path":"src/app.rs","ttl_secs":300}`. Omit `path` for the whole workspace. Repeat to renew, inspect with `lock_list`, and use the same owner and path with `lock_release`. TTL defaults to 300 seconds and accepts 1–86400. Locks persist across restarts until expiry or release. Up to 1,024 locks can be active per session.
- Pass the same `owner` to `vfs_write`, `vfs_append` and `vfs_delete`. Conflicting and anonymous VFS changes, including parent directory deletes, are refused while held. Lock comparisons ignore case even on Linux. While a lock is active, mutations require portable paths without links, and snapshot rollback and WASI execution are blocked for the whole session. Reads remain available. Owner names are self-declared, so coordinate only with trusted agents. Locks do not cover mounts, native commands or external filesystem changes. The remote listener rejects lock management and owner claims, including owner claims in scheduled tool calls.

### Connecting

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

**Browser (`browser`)** drives Chromium, Google Chrome, or Edge with `--headless=new` and `--no-sandbox` on Unix. On Linux, software rendering uses ANGLE with VROOOM or SwiftShader. On Windows, software rendering uses plain `--disable-gpu` so Chrome can keep the faster `d3d11-warp-webgl` path; pass `--swiftshader` only when you explicitly want SwiftShader. Pass `gpu: true` or `--gpu` to keep hardware acceleration, including ANGLE/D3D11 on Windows for WebGL and Three.js pages. Headless Chrome also disables background timer throttling so a hidden page cannot stretch waits. On Windows, headless Chrome keeps the host `LOCALAPPDATA` and related system folders, while OSminiAI’s own isolated profile stays under the OSminiAI home directory.

### Linux CPU renderers: SwiftShader and VROOOM

On Linux, OSminiAI uses **auto** by default for CPU rendering. **VROOOM** (Google's Vulkan software ICD, written in Rust, Apache-2.0) can be faster for heavy WebGL / Three.js / 3D pages on CPU-only machines. Outside Linux, the default is silent and behavior is unchanged. Explicit `vrooom` or `auto` requests there print a short note to stderr.

Pick a CPU renderer in one of three ways, in this precedence order:

1. The CLI flag on a browser adapter run: `osminiai adapters run headless_browser_screenshot --url ... --cpu-renderer <swiftshader|vrooom|auto>`
2. The `cpu_renderer` tool argument in JSON args or MCP browser tools (`"cpu_renderer": "vrooom"`)
3. The environment variable `OSMINIAI_CPU_RENDERER=<swiftshader|vrooom|auto>`

Values are case-insensitive; an invalid value fails with a clear error listing `swiftshader, vrooom, auto`. The existing `--swiftshader` boolean keeps working and means SwiftShader.

- **Default (no setting):** On Linux without a graphics card, use VROOOM when usable and SwiftShader otherwise. With a graphics card, keep SwiftShader for CPU rendering.
- **`swiftshader` (explicit):** use SwiftShader even when VROOOM is usable.
- **`vrooom` (explicit):** use VROOOM when the bundled ICD and its required libraries are present — even if a hardware GPU exists (but if `--gpu` is set, the hardware path wins as always). If VROOOM prerequisites are missing, OSminiAI never fails the render: it falls back to SwiftShader and prints one short warning on stderr.
- **`auto`:** pick VROOOM only when no hardware GPU is detected, the bundled VROOOM ICD (library + manifest) is present, and `libwayland-client.so.0`, `libxcb.so.1`, and `libxcb-shm.so.0` are all resolvable; otherwise SwiftShader.

When VROOOM is selected, the browser launch swaps the SwiftShader flags for the VROOOM backend (`--use-gl=angle --use-angle=vulkan --ignore-gpu-blocklist --enable-features=Vulkan`) and sets `VK_ICD_FILENAMES` and `VK_DRIVER_FILES` on the browser child process to the bundled ICD manifest. Browser children run with a cleared environment, so these variables are set explicitly for VROOOM and never leak into SwiftShader runs. The renderer choice is part of the warm-browser pool key, so switching renderers relaunches the browser.

The bundled VROOOM files live in a `vrooom/` folder next to the `osminiai` executable (alongside `osminibrowser/`): `libvulkan_vrooom.so`, `vrooom_icd.json` (the manifest stores the relative library path), and `LICENSE-VROOOM.txt`. VROOOM is Apache-2.0 licensed; the license file ships in the tarball. For testing or custom layouts, `OSMINIAI_VROOOM_DIR` points OSminiAI at a different directory containing those files. Library resolution checks `/lib`, `/usr/lib`, `/lib/x86_64-linux-gnu`, `/usr/lib/x86_64-linux-gnu`, `/lib/aarch64-linux-gnu`, `/usr/lib/aarch64-linux-gnu`, `/usr/lib64`, and `LD_LIBRARY_PATH` entries, then the `ldconfig` cache.

Set `OSMINIAI_BROWSER=/path/to/headless_shell` to override browser discovery. An executable path takes priority over `adapters.json`'s `overrides.browser`, bundled OSminiBrowser, and system browsers. Blank or non-executable paths are ignored.

### osminiai doctor

`osminiai doctor` prints a short human report of the rendering environment: the OS and arch, whether a hardware GPU was detected (on Linux, by looking for `/dev/dri/renderD*` render nodes), the bundled browser path, and SwiftShader/VROOOM readiness. `osminiai doctor --json` emits a stable JSON schema that AI agents can read:

```json
{
  "version": "1.8.7",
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
    "configured_cpu_renderer": "auto",
    "default_cpu_renderer": "auto",
    "recommended_cpu_renderer": "vrooom",
    "hint": "On Linux, auto uses VROOOM when no hardware GPU is detected and vrooom.usable is true; otherwise it uses SwiftShader. Use --cpu-renderer vrooom to request VROOOM explicitly or --gpu for hardware acceleration."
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

### Writable projects and host commands

These features start off. Use the same OSminiAI home for the CLI, dashboard and MCP server. Keep it separate from the project. The default home is `./.osminiai`, so launch outside the project or set `OSMINIAI_HOME` first.

`osminiai host ...` picks the home to edit in this order: `--home`, then `OSMINIAI_HOME`, then the home of the desktop app or dashboard that is running now (advertised as `home` in the user-level `desktop.json`; a record is used only if it has a loopback URL, its process is still running and its port accepts connections, so files left by a crash are ignored), then `.osminiai` beside the `osminiai` executable if that folder exists (the installed Windows app layout, for example `C:\Users\you\OSminiAI\.osminiai`), then `./.osminiai`. It prints the home it edits to stderr. Only `host` does this. The desktop app, dashboard and all other commands still use `--home`, `OSMINIAI_HOME` or `./.osminiai`, so `osminiai mcp` started from another folder needs `--home` (or `OSMINIAI_HOME`) pointing at the app's home to see its host settings.

```sh
osminiai host bind app /absolute/path/to/project --ask
osminiai host preset dev
osminiai host set git allow
osminiai host set node deny
osminiai host options --timeout-ms 120000 --real-path
osminiai host show
```

Or run `osminiai host key` and enter the new private key in **Host settings** on the local dashboard. This rotates the previous key. Both interfaces manage `<home>/host.json`. Use `host unbind app` to revoke the binding. Existing read-only mounts stay read-only.

- Use ordinary file tools on `mounts/app/…`. Omit `--ask` to allow project edits without prompting. With it, edits and commands in that project require approval. A pending action returns an ID. Review it in Host settings or `host show`, then use `osminiai host decide ID allow` or `deny`. Allow authorizes one identical retry within five minutes of the request. Keep the home private. Requests may contain arguments, stdin and file previews.
- The dev preset adds missing entries for git, cargo, npm, node, python, python3, pip and uv in `ask` mode, including installs. Use `host set PROGRAM allow|ask|deny` for individual bare executable names. These rules override the built-in list for that program. **The separate `host preset shells` adds bash and sh on Linux/macOS or cmd, pwsh and powershell on Windows in ask mode. Shells, interpreters, build scripts and package managers can execute arbitrary code.** Presets preserve existing rules and do not install programs. The manual macOS check in GitHub Actions only compiles targets. It runs independently of releases. Folder checks apply to OSminiAI file tools. An authorized command runs as your OS user and can access anything you can, including other directories, credentials and OSminiAI settings. Only grant trusted commands and arguments.
- Foreground, background and scheduled native commands refuse the running executable and files named `osminiai` or `osminiai-desktop` (including `.exe`). They set `OSMINIAI_AGENT_COMMAND`, which makes the CLI refuse `host`. An allowed shell or interpreter runs as the same OS user and can bypass this by clearing the marker or editing settings directly.
- For configured programs, MCP `native_run` and `native_start` accept `program`, `args`, optional text `stdin`, `cwd` such as `mounts/app/src` (defaults to session workspace), and `timeout_ms`. For example, use `{"program":"npm","args":["install"],"cwd":"mounts/app"}`. Foreground commands (`native_run`, CLI `run`, and scheduled or tool tasks) stop after the configured timeout, 600,000 ms (10 minutes) by default. A `timeout_ms` may shorten that limit but not extend it. Set `host options --timeout-ms 0` for no limit. Background commands from `native_start` have no timeout: they run until they exit, `native_stop` stops them or OSminiAI shuts down, unless the call passes its own `timeout_ms`. At most 32 background commands run at once. Each options call replaces `--inherit-env` and `--real-path`, and replaces the timeout only when `--timeout-ms` is given. Add `--real-path` for host PATH and `--inherit-env` to pass the environment including secrets. Some toolchains need both.
- Use `native_list`, `native_log` and `native_stop` with the same server and session. Log and stop take the returned `id`. Up to 32 jobs retain bounded stdout and stderr tails. Stop, an explicit timeout and orderly shutdown terminate the Unix process group or Windows job. Detached Unix processes can escape the group. Changing a rule does not stop existing jobs.
- Before a project command, overwrite, append to an existing file or delete, OSminiAI saves regular files under `<home>/checkpoints`. Standalone Git roots also get a temporary-index commit at `refs/osminiai/ID`, leaving HEAD, branches, the index and stash alone. Git must be available for Git projects. Stop writers, then select Restore or use `osminiai host undo app ID` with an ID from `host show`. Undo moves displaced files to `<home>/trash`. Keep enough space for both. There is no automatic pruning.
- Checkpoints exclude untracked Git-ignored files, links, empty directories, Git metadata and effects outside the selected project. A workspace command has no project checkpoint. Files above 32 MiB or snapshots above 256 MiB block the risky step. Linked worktrees and submodules are unsupported. Checkpoints are not atomic against concurrent external changes.

### Desktop control (Windows and Linux)

Off by default. Available on Windows and Linux (X11, plus experimental Wayland support). Use local **Host settings** with the dashboard key or run `osminiai host desktop screenshot` and/or `osminiai host desktop input`. Each lasts ten minutes. **Stop both immediately** with `osminiai host desktop off` or the dashboard off button. Turning off or changing either setting immediately revokes pending and granted approvals. Input events already delivered to the OS cannot be recalled.

- On Windows, Notepad and Paint are built in; on Linux, common text editors and utilities can be targeted, or you can add trusted apps explicitly. In **Host settings** add or remove a trusted app, or use `osminiai host desktop-add <path>` and `osminiai host desktop-remove <path>`. The full canonical path must match the window process image. Paths persist while off. Changing the list cancels desktop approvals. OSminiAI and known shell, terminal, script host, browser, system management and remote-control executable names are blocked. Names cannot identify every renamed program. Only add paths protected from replacement.
- Local MCP over stdio or loopback only. Either switch exposes eligible window titles, IDs, executable names or paths and bounds via `desktop_windows` on Windows, Linux X11, and Linux Wayland under Sway (via Sway IPC). **Global window listing and focus are not available on Wayland (except under Sway)** because `xdg-desktop-portal` intentionally does not expose them; on other Wayland compositors, `desktop_windows` returns the `"wayland-portal"` target for portal-session input.
- Use `desktop_screenshot` for a primary-screen PNG (uses `xdg-desktop-portal` Screenshot on Wayland). Copy a listed `target` into each input request. **Wayland input is experimental**: it requires an `xdg-desktop-portal` RemoteDesktop backend and one-time user consent (saving a restore token locally while enabled so you do not have to re-approve every action), and first-character warmup or compositor behavior can vary.
- Use `desktop_click`, `desktop_right_click`, `desktop_double_click` or `desktop_scroll` with physical primary-screen pixel coordinates `x`, `y`. Scrolling takes signed `steps` from 1 to 10 up or −1 to −10 down.
- `desktop_type` takes literal single-line `text` up to 256 characters. `desktop_key` accepts one `key` from Enter, Tab, Escape, Backspace, Delete, Left, Right, Up, Down, Home, End, PageUp, PageDown, Ctrl+A, Ctrl+C, Ctrl+V, Ctrl+X, Ctrl+S, Ctrl+Z or Ctrl+Y. **Ctrl+V pastes unknown clipboard content. Ctrl+S and file dialogs can read or write files.**
- Each capture or input request needs separate approval. Refresh **Host settings** or run `osminiai host show`, review the entire action, then use Allow once or `osminiai host decide ID allow` (or `deny`). The caller retries identically within five minutes of requesting and before the power expires. A failed focus check also consumes the grant. Remote MCP, scheduled tasks, skills and recorder replay cannot call these tools.
- **Screenshots are pixels and cannot be redacted.** Hide sensitive information, including approval details, before capture. The requesting client receives the image. Typed text stays out of OSminiAI logs, feed and Mini. Configured secret literals are rejected. Full approval details can remain in plaintext in `<home>/desktop-control.json`, including expired requests until the next write. Protect this directory and avoid typing secrets.
- **Desktop input can affect the whole desktop. These checks are guard rails, not a sandbox.** Only visible, non-elevated, eligible windows on the active desktop can be targeted. The OS or window manager may refuse foreground activation. Focus, content or pointer position can change even after verification. Avoid concurrent interaction. Other platforms (such as macOS) return an unsupported error.

### Remote MCP

First disable Auto Port Forward. **UPnP, PCP or NAT-PMP can expose the feed port to the internet. Plain HTTP exposes the shared Bearer token and tool data.** Prefer Tailscale. Enable Remote Agent Feed, then separately enable **Remote MCP** in local Host settings or run `osminiai host remote-mcp true`. Use `false` to disable it. Rotate the feed token if anyone else has it.

Send JSON-RPC via `POST /mcp` on the feed port (normally 7429) with `Content-Type: application/json` and `Authorization: Bearer TOKEN`. The 16 KiB request limit applies. Sources must be loopback, private IPv4 or 100.64.0.0/10. A proxy can obscure the real source. Only share the token with trusted agents. Use `tools/list` for the subset available, including workspace access, commands, saved skills and scheduling. They use the same permissions as local agents. The same authentication and source restrictions apply to resources and prompts. Resource reads stay within readable session workspaces. Prompt goals and resource contents undergo literal secret filtering. The remote listener has no admin or approval decision route. Turning off remote access leaves submitted jobs in place.

### Named secrets

Use local Host settings with the host key or pipe one line (up to 4096 bytes) from a trusted source to one of these commands. The header value includes any required prefix such as `Bearer `.

```sh
osminiai host secret package env npm NPM_TOKEN
osminiai host secret service header https://api.example.org Authorization
osminiai host remove-secret package
```

Each name has one binding. Setting it again replaces it. Environment injection requires a host-configured command and follows its policy. HTTP headers apply to every permitted fetch on that exact origin (scheme, host and port). Those requests bypass proxies and never follow redirects. Prefer HTTPS. Agents can use the authority of a binding. Store only narrowly scoped credentials.

Values are plaintext under `<home>/private-secrets` with private filesystem permissions, without OS-keychain encryption. Keep the home and backups private. Read-only mounts overlapping home are hidden when secrets are configured or remote MCP is on. Literal redaction covers captured command streams, HTTP responses before saving or base64 encoding, tool replies, recording and status messages. It cannot prevent an allowed command or service from transforming, copying or exfiltrating a secret. It does not erase existing files or history. Avoid short or common values and never paste secrets into tool arguments.

### Scheduled work

Call MCP `task_submit` with a payload like one of these.

```json
{"payload":{"kind":"tool","tool":"vfs_list","arguments":{"path":""},"schedule":{"interval_ms":60000}}}
```
```json
{"payload":{"kind":"skill","name":"daily-report","vars":{},"schedule":{"cron":"0 9 * * 1-5"}}}
```
```json
{"payload":{"kind":"command","program":"git","args":["status"],"cwd":"mounts/app"}}
```

Omit `schedule` for an in-memory one-shot task. Recurring jobs use the default session without dependencies. One kernel per home runs them and persists the last 16 results per job in `schedules.json`. Inspect `task_list` and `task_status` or call `task_cancel` with the job ID to stop future runs. In-flight actions may finish. Jobs resume on kernel startup, run once if overdue and may retry an interrupted run. Intervals start after completion (minimum 1000 ms). Cron uses UTC minute, hour, day, month and weekday (Sunday 0 or 7), with numeric lists, ranges and steps. Runs of a job never overlap.

Scheduled tools include file operations, memory get/set, HTTP, Wasm, snapshot creation, foreground commands and saved skills. Each run checks current permissions. A host approval request fails that run. A human can authorize one identical retry within five minutes. Jobs cannot decide approvals or change grants.

### Browser logins and file transfers

Login retention is off by default. Run `osminiai host keep-login default` or enter a session ID in local **Host settings** under **Keep browser logins**. That session gets a separate private Chromium profile under OSminiAI home. To sign in — even on a headless server with no desktop browser — click **Sign in** next to the session in **Host settings** (or run `osminiai host sign-in default` for instructions). That opens a live streamed OSminiBrowser view right inside **Host settings** where you can enter the website address, click, type, paste, and finish signing in, then click **Done signing in** so the login session is saved for later tasks. Only the owner can open this view, keystrokes and cookies are kept in memory and never logged, and the sign-in view closes automatically after 5 minutes of inactivity. Note that some websites (such as Google) may block sign-in inside embedded/headless browsers. Any caller able to use that session can act as its signed-in user. Session IDs are not authentication. Persistent cookies and site storage can survive browser restarts, subject to site expiration and browser support. `fresh_profile: true` bypasses retention. To delete this data and turn retention off, choose **Forget logins** or run `osminiai host forget-logins default`. If busy, close that session's browser or stop its daemon first.

In `headless_browser_interact`, existing click and type steps use real browser input. Type replaces the current selection after selecting the field contents. New step examples include

```json
[
  {"action":"hover","selector":"#menu"},
  {"action":"press","key":"Enter","modifiers":["Control"]},
  {"action":"scroll","delta_y":500},
  {"action":"upload","selector":"input[type=file]","path":"mounts/app/report.pdf"},
  {"action":"download","url":"https://example.org/export","output":"exports/data.bin"}
]
```

Press acts on the focused element. Scroll accepts an optional selector and horizontal `delta_x`. Download makes a direct HTTP(S) request with browser credentials to a caller-named workspace file. It does not capture downloads triggered by clicks. Browser file transfers are capped at 16 MiB and downloads also respect the adapter output limit.

For MCP or skill `http_fetch`, choose one of `body`, `body_base64` or `body_file` (16 MiB decoded). Set `response_base64: true` to get standard base64 in `body` without text extraction. Use `save_to` to write raw bytes. The configured response limit (2 MiB by default) truncates inline results and rejects oversized saves. Domain rules apply to redirects too.

Use relative paths with forward slashes. Uploads, HTTP input files and HTTP saves accept workspace files or `mounts/ALIAS/file` from a writable project binding. Project saves follow its approval mode and checkpoint existing files. Approval covers the received bytes, so retrying repeats the HTTP request. Avoid retries of non-idempotent operations.

### Read-only host mounts

Large texture or game-asset folders can stay on disk. Register them once, then read them as `mounts/<alias>/...`. These mounts reject file-tool writes and paths or symlinks that escape the mounted folder.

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

When the app is running for the same home, `osminiai skills run` uses its session and host settings so model picks appear in the live Activity feed. Without a running app, or with `--memory-only` or `--mount-ro`, the CLI runs locally. If a forwarded request fails, the CLI reports the error without retrying the skill locally.

Four example recipes ship in `skills/`:

- `page-snapshot` captures a web page screenshot and writes a short metadata file
- `blender-preview` runs a Blender Python script, then renders a preview image
- `setup-free-stack` writes the Free AI Stack setup message into the workspace
- `free-stack` checks whether the local router, Ollama, and ComfyUI are reachable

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

Adapter tests use stub Chrome, Blender, and FFmpeg scripts, so `cargo test` passes on machines without those applications installed. Coverage includes discovery, argument construction, Chrome GPU flags, Windows and Linux software rendering defaults, the Linux SwiftShader/VROOOM CPU renderer flags and `cpu_renderer` parsing (CLI flag, JSON arg, env var, invalid values, fallback decisions, VROOOM readiness with temp directories), the `osminiai doctor` JSON schema, timer-throttling flags, persistent browser profiles, lock fallback, `--fresh-profile`, `--ai-fast` blocked URLs, `--block-media`, reduced-motion CSS, `wait_stable`, site-profile auto GPU and headless-shell choices, named live-tab reuse, daemon metadata, multi-shot screenshots, default `wait_ms` of 0, `wait_until` parsing, the DevTools step runner, `wait_for` (including `"raf"`, `"mutation"`, `"interval"`, error propagation, and navigation survival), `wait_for_selector`, `init_script`, interact viewport and `set_viewport`, warm Chrome reuse and idle relaunch, read-only mount path checks, Blender frame-range and device args, `vfs write --from-file` / `--stdin`, portable `adapters.json` lookup, `adapters set`, policy and capability checks, VFS staging and output import, timeouts, MCP tool registration, skill recipe validation, template substitution, snapshot rollback, `--dry-run`, CLI/HTTP/MCP skill commands, the Skills dashboard tab, multi-tool portable installs, `.zip` / `.tar.gz` / `.tar.xz` / `.7z` extraction, and catalog resolution for `ffmpeg`, `node`, `jq`, and `yt-dlp` on Linux x86_64 and Windows x86_64. When Chrome is installed, a live test also checks screenshot pixel size and `localStorage` setup before page scripts.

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

## Mini 1.9.18 on your phone

> **Already have Mini on your phone? Uninstall the old app once, install 1.9.18, then scan the pairing code again. This is a one-time step.**

Mini 1.9.18 is signed with a new signing key, so Android cannot install it over an older Mini.

## Mini signing key (for bot teams)

Mini 1.9.18 and later are signed with a new release key (RSA 4096, alias `osminiai-mini`).
Public certificate SHA-256: `307c81a6f339bf65d57294052df90989f7e29cfa4ca95fb1491e3d1029459da7` (also pinned in `android/mini-release-cert-sha256.txt`).

Where the key copies live (never commit or print them):

1. Maintainer build host: a private directory outside the repository (folder `700`, files `600`) containing the PKCS12 keystore, a `signing.properties` file, and a certificate SHA-256 note.
2. Offline maintainer backup: a separate private backup outside the repository, readable only by the owner.
3. GitHub Actions environment `mini-release` on `jblack541-sketch/osminiai`, restricted to `v*` tags and the `main` branch (never pull requests, forks, or other branches): secrets `OSMINIAI_MINI_KEYSTORE_BASE64`, `OSMINIAI_MINI_STORE_PASSWORD`, `OSMINIAI_MINI_KEY_ALIAS`, `OSMINIAI_MINI_KEY_PASSWORD`.

How to sign:

- Automated releases (`release.yml`): allowed triggers are pushing a `v*` tag, or manually running `workflow_dispatch` from `main` or an existing `v*` tag (targeting an existing `v*` tag). Dispatches from other branches or forks fail early without access to signing secrets. The `android-mini` job checks the release tag, Android version, signing keystore, and pinned certificate fingerprint before building, builds the unsigned APK without secrets, signs it with the `mini-release` environment secrets, re-verifies the certificate and APK package/version, and attaches `Mini-OSminiAI-companion-v<version>.apk` (with its checksum in `SHA256SUMS.txt`) to the GitHub release. A mismatch fails the release.
- By hand: download the `mini-unsigned-release-apk` artifact from the `release-dry-run` workflow, then run `OSMINIAI_MINI_SIGNING_PROPS=/path/outside/repo/signing.properties scripts/sign-mini-release-apk.sh Mini-OSminiAI-companion-unsigned.apk`. The script refuses to write output if the certificate does not match the pinned fingerprint.
