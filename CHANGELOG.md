# Changelog

## Unreleased

- Mini phone: **general files** (#24). The phone can pick any document with the system file picker, send it to a bot, list every file in Team and download or share it (PDF, text, zip, Office files and pictures). The PC refuses programs and scripts, files whose content does not match their extension, empty files and uploads over 8 MB.
- Mini phone: **approvals and agents** (#25). New owner-only `/api/phone/*` endpoints list waiting approvals (including paid cloud GPU jobs with cost and the monthly limit), approve or deny them, list launchable agents and runs, and start or stop an agent. They accept only the paired phone's token; agents, the bot token, the Remote Agent Feed token and unpaired callers get 403. Every decision needs an explicit `confirm` string (`approve:<id>`, `deny:<id>`, `start:<agent>`, `stop:<run>`) sent after the owner taps Confirm on the phone, otherwise 428. Paid approvals keep the monthly spend guard: an over-limit job is refused and billing is checked again before it starts. Raw `command` launches are never accepted from the phone.

## v1.9.30

- Team posts work from any folder: all Team commands now use the same data folder lookup, so `osminiai team post` no longer fails with 404 when run outside the install folder. `team route` and `team doctor` check the same posting address, a 404 error names the address, settings and folder in plain words, and the local desktop app accepts Team posts.

## v1.9.29

- Bypass Watchdog: the running app checks every 12 seconds for bot jobs that start Chrome or Edge in automation mode instead of OSminiBrowser, works out which bot did it, pings that bot, posts a note to Team and shows a notice you can dismiss. Optional auto-stop is off by default. New commands `osminiai watchdog status`, `scan` and `test`.
- OSminiBrowser: new `uncapped_fps` / `--uncapped-fps` option and `uncapped-fps` skill for measuring frame rates above 60 fps. Off by default.

## v1.9.28

- Bots pick the best model for each job by themselves: built-in agents, Team bot jobs, skills and the command line share one picker that chooses by job type, size, content rules and cost, using free models unless you turn paid ones on, and local models when your PC is idle. Each pick shows a plain line in Activity.
- Model routing now lives in Settings, under Overview. The separate Auto Agent tab is gone.
- New commands `osminiai team run`, `osminiai run --task` and `osminiai agent pick`, and new endpoints `POST /api/bots/pick`, `/api/bots/run` and `/api/team/run`.
- Builds are faster: lighter development and test builds, and release builds on GitHub run tests alongside packaging with cached dependencies.

## v1.9.27

- Command-line Auto Agent jobs (`osminiai agent run`, `status`, `cancel`, `resume`, `providers`, `export`) now go through the running desktop app, share its data and show up in its Activity.
- Local models (Ollama, LM Studio) are used first when your PC is idle and skipped when it is busy (ComfyUI, Blender, games, heavy GPU/CPU use), with an on/off switch and a load readout in the Auto Agent tab. Local models are sized to fit your graphics card.
- The Auto Agent will not finish a job while a file it was asked to make is missing.

## v1.9.26

- New **Auto Agent**: give it a job and it uses free AI models to do it, switching models automatically when one hits a limit and carrying the work over so nothing is lost. It works through OSminiAI's own tools (workspace, undo snapshots, skills, headless browser and Blender adapters, Activity). Paid models stay off unless you turn them on. Add one free key (OpenRouter, Gemini or Groq) for the smoothest ride. Command line: `osminiai agent run "..."`.

## v1.9.25

- Team connection health: OSminiAI notices when a bot's Team connection drops, warns in plain words after 10 minutes or 5 failures (exit code 5, `health` in JSON), and `osminiai team doctor [--fix]` checks and can repair the connection. Queued outbox posts are sent automatically once a post succeeds. Bots send heartbeats, and bot cards show Last seen / Stale.

## v1.9.24

- Fixed a bug in 1.9.23 that showed the old desktop layout. The new layout is back, and you can click the version number in the top bar to open Updates again.

## v1.9.23

- Click the version in the desktop top bar to check for updates or change Auto-update. Checking leaves your current version in place. Choose **Install update & restart** when you're ready.
- The desktop app closes promptly after an update, even with Activity or Team open. Windows has a second way to reopen the app if the first attempt fails.

## v1.9.22

**What's new:**
- Activity and Watch show live progress from built-in agents and external Team bots. Team wake runs show **Working** immediately. The sidebar Activity tab and Watch Details log refresh automatically without flicker.
- Windows desktop repair retries on the next launch after an interruption. The CLI launched as `OSminiAI-Desktop.exe` without arguments opens no command window.
- Watch sets up the default agent on fresh installs without a visit to Agents.
- Windows `osminiai doctor` skips Linux-only `.so` libraries.
- Android Mini companion 1.9.22 (`versionCode` 22) is signed with the same release key.

## v1.9.21

**What's new:**
- Automatic tool detection: scans your computer for already-installed tools (Blender, ffmpeg, Node, Python, Git, ImageMagick, yt-dlp, Ollama, LM Studio, ComfyUI) and shows them in the Catalog as installed so you don't have to download duplicates.
- Watch screen: see what agents are doing right now, review steps and tool runs, request an approved desktop screenshot, and click Stop to halt after the current step.
- Redesigned Android Mini companion 1.9.21 (`versionCode` 21): compact dark home with built-in agents and Team bots together, Agents/Watch/Tools tabs, full-screen chat with agent switcher, `+` menu for photos/files, image cards, and approvals pinned above the composer. Signed with the same pinned release key as 1.9.18–1.9.20.

**Know these limits up front:**
- Tool detection is untested on macOS, and a closed ComfyUI Desktop is not detected.
- Watch desktop view is not live (each screenshot needs approval), team bots and connected apps were not tested with real ones, Stop takes effect after the current step, and Watch was tested only on Linux and Windows.
- Mini was tested only on an Android 14 Pixel 6 emulator with a mocked model; paid choice, real media, voice, and the floating bubble were not tested end to end; there is no iOS app; private agents need `osminiai host phone-control allow` on the PC (off by default).
- Still-relevant 1.9.20 limits: no macOS build yet; online image/video services tested only against stand-ins; online video is paid only; ComfyUI Desktop is not auto-started; local chat pauses during local image/video generation on small GPUs (12 GB VRAM or less); catalog image/video models not yet tested on real hardware; Linux ComfyUI auto-start is unit-tested only; editor-format ComfyUI workflows with subgraphs/Reroute/PrimitiveNode/muted nodes need Export (API); Linux Wayland input remains experimental; Android Mini does not include desktop AI setup screens.

## v1.9.20

> Note: v1.9.19 was never published (its Windows build failed a timing test), so v1.9.20 is the next release after v1.9.18.

**Know these limits up front:**
- Online image and video services have only been tested against stand-ins (not live cloud APIs).
- Online video is paid only (no reliable free online video provider without a card).
- ComfyUI Desktop is not auto-started (used if already open; auto-start covers Windows Portable and Git + venv).
- Local chat pauses while making local images or video on small graphics cards (12 GB VRAM or less).
- Catalog image and video models have not been tested on real hardware yet (PC testing used existing ComfyUI workflows).
- No macOS build yet; Linux ComfyUI auto-start is unit-tested only; editor-format workflows with subgraphs, Reroute/PrimitiveNode, or muted/bypassed nodes need Export (API) in ComfyUI; Linux Wayland input remains experimental; Android Mini does not include the desktop AI setup screens.

**What's new:**
- Redesigned Agents and AI layout: chat-first workspace, agent sidebar, inline approvals, Agent details drawer, and a dedicated AI setup page (This PC, Free cloud AI, Rented GPU jobs, Servers & other computers).
- Plain-language image and video generation through normal agents (including the built-in Workspace Assistant) without widening other file/system write permissions. Routing order: local installed model -> saved custom workflow -> ComfyUI workflows already on this PC -> free online -> in-chat choice card before any paid approval (including when a free online provider fails).
- Read-only ComfyUI workflow discovery (`user/default/workflows`, configured ComfyUI folder, and nearby setup/workflow folders): auto-uses API-format text-to-image workflows and converts standard editor-format workflows via the running ComfyUI's `/object_info` (never modifies user files).
- Automatic ComfyUI start ("auto-start ready" status pill) and GPU memory handoff on small GPUs.
- Online images & video settings for Cloudflare Workers AI, xAI, fal.ai, OpenRouter, Google Gemini, and OpenAI-compatible endpoints behind the choice card and human approval gate.
- Clearer fresh-setup labels ("App running", "No AI connected yet") and agent proposals scoped to the proposing agent.
- Android Mini companion 1.9.20 (`versionCode` 20), signed with the same pinned release key as 1.9.18.

## v1.9.18

> **Already have Mini on your phone? Uninstall the old app once, install 1.9.18, then scan the pairing code again. This is a one-time step.** Mini 1.9.18 is signed with a new signing key, so older Mini versions cannot update in place.

- New server choices: **Use this computer as my server** (CLI `osminiai servers setup` and a dashboard button) sets up the current computer as an always-on OSminiAI server and Team hub. It uses a systemd user service on Linux or a startup task on Windows, checks memory, disk and processor type (warning below 2 GB memory), and warns when sleep or hibernate may be on, with plain steps to turn it off. `osminiai servers options` lists your own computers first, then Oracle, with card, billing and duration.
- Server links: `osminiai servers link-code`, `add`, `list`, `send`, `pull`, `sync`, `backup`, `files` and `control`, plus a **Servers and your computers** dashboard panel. They connect servers and PCs through the existing Team link (Remote Agent Feed over Tailscale) with a separate link key. Transfers are chunked, show progress, resume after an interruption and check every file with SHA-256. Folder sync works one way or both ways, keeps both copies when both sides changed, and never deletes. `backup` copies a server's agent data to your PC.
- AI guides on servers: spare-PC setup and the cloud/Oracle setup write AGENTS.md and CLAUDE.md (home and workspace), plus GEMINI.md and MCP settings where those tools exist, and a login note. `osminiai servers guides --yes` writes them again, and `osminiai guide` prints them. Guides that were not edited are refreshed when OSminiAI starts after an update. One line for a bare Linux machine: `curl -fsSL https://osminiai.org/install.sh | sh && osminiai servers guides --yes`.
- Windows backups and transfers skip runtime `.lock` files, which the running OSminiAI keeps locked (Windows refused to read them).
- Render routing to your own PC: when a machine has no Blender or no GPU, `osminiai servers render` and the Blender adapters (`headless_blender_render`, `headless_blender_python`) can send the scene/script over your private server link to a linked PC that has Blender and has opted in (`osminiai servers allow-render on`, off by default), render only `.blend` files there (scripts are not accepted over the link), and bring the verified output back. When no opted-in PC is linked, OSminiAI says so plainly and offers the slow local CPU route (`--local-cpu`) only where Blender is installed.
- Post-update repair: on startup, OSminiAI checks shipped setup files near the binary (including the 9 Free AI Stack and skill files that v1.9.16's updater could leave behind) and refreshes any file that still matches an older shipped SHA-256 hash, leaving user-edited files untouched.
- Update rollback recovery: manual updates (`osminiai update`) on managed Linux installs now keep the previous version (including `osminiai-desktop` alongside `osminiai`) so `osminiai update --rollback` can reliably restore it.
- The **Servers and your computers** dashboard panel now shows short plain-language results instead of raw JSON.
- Linux desktop app (x86_64 and ARM64): ships the native `osminiai-desktop` dashboard window, floating Desktop Mini companion with speech bubble, system tray menu, Start menu and autostart entries (`osminiai setup --shortcut --autostart`), dark-mode dropdown polish, and automatic delivery of `osminiai-desktop` when updating from v1.9.17 on a graphical desktop (falling back cleanly to headless/browser mode when no desktop display is present).
- Linux Mini voice: Mini can speak replies on Linux (x86_64 and ARM64) using local Kokoro ONNX voice setup (`kokoro-v1.0.int8.onnx` with pinned ONNX Runtime, set up automatically or with `osminiai setup --voice`), playing synthesized WAV audio via `aplay` and falling back to system speech (`espeak-ng`, `espeak`, or `spd-say`) when needed.
- Desktop control on Linux (X11 and Wayland) and Windows: opt-in, approval-gated screenshot, click, right-click, double-click, type, key, and scroll actions, with automatic revocation when turned off. Windows and Linux X11 support window listing and focus. On Wayland, screenshots use `xdg-desktop-portal` Screenshot; Wayland input is **experimental** (requires an `xdg-desktop-portal` RemoteDesktop backend and one-time user consent; first-character warmup/compositor behavior can vary) and **window listing and focus are not available on Wayland** (except under Sway).
- Keep-login streamed browser sign-in: sign in to websites on a headless server or PC from the **Host settings** page using a live streamed OSminiBrowser view, keeping the login session for later tasks. Only the owner can open it, keystrokes and cookies are never logged, and it closes automatically after 5 minutes of inactivity.
- Android Mini companion 1.9.18 (`versionCode` 18): attach and download general files (not just photos, up to 8 MB per upload; programs and scripts are blocked), review and approve or deny waiting requests, and start or stop agents from the phone after an explicit confirm tap. A host-side `phone_control` toggle in **Host settings** (`osminiai host phone-control allow|revoke`, off by default) controls whether a paired phone can approve requests or manage agents. The Android APK is built and signed with the pinned Mini release key by `release.yml` and attached to the GitHub release.
- Portable Ollama and Node.js installs on Linux (x86_64 and ARM64): `osminiai tools install ollama` and `osminiai tools install node` now download and verify portable releases automatically without requiring a GitHub token, streaming large Ollama archives and preserving their shared-library links.
- Active Linux firewall (UFW) warning: when UFW is active on Linux and blocks the Team/Remote Agent Feed port, `osminiai doctor`, Team hub/server setup, and the Pair Phone panel warn you and show the rule needed to allow it.
- Windows GPU detection improvements: model recommendations on Windows now detect AMD and Intel GPUs in addition to NVIDIA, read VRAM sizes above 4 GB accurately, and ignore software-only display adapters (such as Microsoft Basic Display Adapter and Basic Render Driver) so CPU-only machines are not misreported as having a hardware GPU.
- Local AI background-summary reliability fix: background activity summaries now run one at a time and only in the long-lived server, preventing stalls and HTTP 500 errors on local AI backends such as Ollama.
- ComfyUI on Linux CPU: OSminiAI ships no image-generation skill. We verified that a user-made skill can drive a ComfyUI the user runs on Linux CPU, through OSminiAI's skill engine and workspace files, using Apache-2.0/MIT models.

## v1.9.17

- The Linux ARM64 download now includes the bundled OSminiBrowser and VROOOM renderer.
- Cloud server setup installs the whole release folder on Linux x86_64 and ARM64, including the browser, VROOOM, tailnet helper and skills.
- The Tools page offers Linux ARM64 builds of ffmpeg, uv, node, jq, ripgrep, yt-dlp and ImageMagick. For Blender it shows a plain message explaining that there is no official Linux ARM64 build.
- On Linux computers without a graphics card, the default CPU renderer is now auto. It uses VROOOM when usable and SwiftShader otherwise. Computers with a graphics card keep SwiftShader for CPU rendering. OSminiAI respects explicit choices.
- The guides now tell AI agents to use OSminiAI's own features first whenever they can do the job.
- Fixed `OSMINIAI_BROWSER`: OSminiAI checks this manual override first, then `overrides.browser` in `adapters.json`, then bundled OSminiBrowser, then system Chrome, Chromium or Edge.
- Future in-place updates upgrade `vrooom/` and recognize all unmodified Free AI Stack guides. Updating from v1.9.16 uses v1.9.16's own updater, which can leave some old Free AI Stack guides behind.
- GitHub's native ARM64 workflow now tests real portable tool installs and automatic updates. Setup on a real Oracle cloud server remains untested. Windows still has no VROOOM because Google's upstream VROOOM supports only Linux and Android.

## v1.9.16

- Save, Download and Send: you can save a copy of an agent chat, a single reply, a Team post or message, a workspace file or folder, or a saved run result. You can download it, or send it to another in-app agent, Team chat or a paired device. Existing files are not overwritten. A workspace file whose name looks like it holds passwords or keys shows one warning, and you can continue. In-app agents can offer a file for you to save, download or send; an offer does not send anything by itself.
- In-app agents can propose a new agent. The proposal waits in the Agents tab with its details. The agent is created only when you approve it, and it starts read-only with no schedules. Denying it creates nothing. Only your own dashboard can approve or deny a proposal.
- In-app agents are told to use that proposal when asked to make an agent, and not to say something is done unless a tool result shows it.
- When an in-app agent reaches its limit of eight tool calls in one turn, it gets one last reply to say what is done and what is left. If that reply is empty, the chat says the limit was reached and suggests sending "continue".
- Agents have an optional short description, shown in the Agents tab. Existing agent lists load unchanged.
- Recommend a model: in Agents, describe the task and answer whether the work is private. The suggestion keeps private or unsure work on this computer. An optional side-by-side test sends a made-up sample only after you confirm.
- Updates: on Windows, the restart after an update waits for the old program to close, tries again if needed, and keeps the same home and settings. An update replaces the files that ship with the release and keeps your own data and skills you edited. The Team context box no longer lists OSminiAI's own folders, browser profiles or program files as recent changes.
- Cloud GPU jobs: the Free AI Stack switchboard no longer has a Modal route, and the always-on Modal scripts are no longer included. Rented chat, or picture-to-3D with Pixal3D, runs only as one job that you approve in Free AI Stack > Cloud GPU jobs, with a spending limit, a time limit, cancel, and a check that the job stopped. Running Modal jobs from the app has been tested only with a stand-in for Modal. It has not been proven end to end with a real Modal job started from the app.
- Free cloud server: a guided setup can install the switchboard and chosen agents on a free cloud server, with a job queue for when your PC is off. This has been tested on a pretend server on this computer. A real Oracle install has not been proven end to end. There is now an official Linux ARM64 download. The Linux installer and the cloud server setup can use it and check its checksum. The Linux ARM64 build needs Ubuntu 24.04 or newer. It was run on Ubuntu 24.04 ARM64 under emulation. It does not include the bundled browser or the VROOOM renderer, and automatic updates on ARM64 have not been tried.
- Setup: the setup message and guides explain the workstation in everyday words and set up one part at a time.
- The Team page fits on a narrow window. Long choices and rows of buttons no longer run off the side.
- Mini Android stays at 1.9.9; there are no Mini changes in 1.9.16.

## v1.9.15

- Owners can preview and share a Team context box with bots, including a pinned note, Team updates and recent file changes. Bots can search selected folders for snippets. Sharing is off by default.
- The agent guide at docs/agents.md now covers when and how to use each capability, with detail pages for workspaces, automation, Team, and setup. docs/llms.txt is the index.
- Team CLI help and MCP tool descriptions were filled in or corrected. The dashboard, README and Team join text now use the current routing and outbox rules.
- Mini Android stays at 1.9.9; there are no Mini changes in 1.9.15.

## v1.9.14

- Version 1.9.13 was never published; its changes ship in 1.9.14 together with the fixes below.
- Windows remote feed port: on Windows the remote feed now takes its port exclusively, so if another program is already using that port, OSminiAI picks a free port instead of sharing it.
- Corrected the Windows tests for the zip/tar updater, the Blender stub, the exclusive feed bind, and the loopback invite.
- Windows generated wake secrets now receive a protected owner/SYSTEM-only file ACL before writing, including existing and custom save directories; Team connection saves also secure existing credentials directories, connection files, and replacement backups.
- Fixed non-elevated Windows credential saves by creating staging files with a protected owner/SYSTEM-only ACL immediately, before any credential bytes are written; file creation does not request ACL-write access. Existing-directory hardening is limited to dedicated Team credentials directories, with native-operation context on ACL errors.
- Remote bots can register their own public HTTPS webhook wake with `osminiai team wake register` (over the bot's Team connection), generating a private signing secret saved to a `0600` file on the bot and creating a pending request that the owner approves or rejects with one click on the Team tab.
- Approving or rejecting a pending wake is now bound to a cryptographically unguessable request ID covering the bot, destination, and signing configuration shown on the dashboard; if the request changes before the owner clicks, the host refuses with HTTP 409 (`This request changed, please check it again`) with no side effects and the dashboard refreshes immediately.
- Approving a pending wake in the dashboard activates the checked request atomically, trusts it locally, and runs an automatic webhook test; remote registration enforces public-HTTPS-only SSRF rules (DNS rebinding check at registration and each send, no redirects, no commands).
- `osminiai team join` and `osminiai team connect` no longer silently overwrite a saved per-user Team connection pointing to a different hub (or a damaged/unreadable connection file). Rejoining the same hub—including with a rotated token or another bot—still works with no flag and keeps the existing saved address when available; switching to a different hub requires `--replace`, which first saves a unique `0600` backup of the previous connection file beside it.
- `osminiai team join`, `osminiai team route --bot <NAME> --json`, the route-on notice, and the Team Route toggles now show each bot's wake status (`not_set_up`, `waiting_approval`, `ready`, `test_failed`) along with a one-click copyable setup prompt and pending approval controls.
- Dashboard wake approval destinations wrap in full, keeping long addresses readable and Approve/Reject buttons together in the approval banner, Team Route controls, and bot cards.
- Mini Android stays at 1.9.9; there are no Mini changes in 1.9.14.

## v1.9.12

- Windows updates now retry hidden helper startup under PowerShell `Start-Process -Wait`, replace the entire browser folder, and roll back failed batches.
- Windows startup repairs CLI copies installed as the desktop app and incompatible browser files left by 1.9.11 using the verified current release. Set `OSMINIAI_NO_REPAIR=1` to skip repair.
- Windows updater: program files that are in use are moved aside to unique `.old-<timestamp>-<pid>-<n>` names instead of a fixed `.old` that an earlier update may have left locked. When a file is still in use, the new file is staged beside it and a hidden PowerShell helper finishes the swap after OSminiAI exits, then relaunches it. Stale `.old`/`.old-*` backups are cleaned up at startup, and a backup is restored if the installed file is missing.
- Windows updater errors now say a file is read-only only when it has the read-only attribute; otherwise they say the file may be in use.
- Windows updates map each program by name, so `OSminiAI-Desktop.exe` is never overwritten by the CLI `osminiai.exe`.
- Release packages: CI downloads Joe's own pinned OSminiBrowser runtime for each platform (the Windows OSminiBrowser build for the win64 zip, the Linux OSminiBrowser 162 build plus VROOOM for the Linux tarball) by sha256 from the `osminibrowser-runtime-2026-12-28` release, instead of stock Chrome for Testing, and the release stops if a Windows or Linux archive carries the wrong browser. The updater also skips an incompatible `osminibrowser` payload and keeps the installed browser.
- Mini Android stays at 1.9.9; there are no Mini changes in 1.9.12.

## v1.9.11

- Agents PC tool-calling loop: workspace agents can now use tools during a turn. Each agent has a PC Access setting (`tool_mode`): `off`, `read-only` (the default), `ask` (each changing action shows an inline Approve/Deny card before it runs), or `auto` (up to 8 tool steps per turn, with a workspace snapshot taken before any tool that changes files).
- Agent tools: full `workspace/files` access (`vfs_list`, `vfs_glob`, `vfs_search`, `vfs_read`, `vfs_write`, `vfs_append`, `vfs_delete`), Team chat read and post (`team_read`, `team_post`), plus `system_info`, `http_fetch` (turned off for `local-private`), `snapshot_create`, `native_run`, `skill_run`, and `adapter_run`.
- Guided setup: four one-click agent presets (PC Setup & Ops, Workspace Director, Fast Helper, Local Private), a PC Access dropdown with short hints, collapsible tool-step pills in the agent chat, starter prompt chips, and clearer messages when the router or a model provider returns an error.
- Mini Android stays at 1.9.9; there are no Mini changes in 1.9.11.

## v1.9.10

- Free AI Stack router auto-start: OSminiAI now starts the local Free AI Stack router (port 4000) silently in the background on launch when a configured stack is found, with no console window on Windows. Set `OSMINIAI_AUTOSTART_FREE_STACK=0` to turn this off. The Free AI Stack panel also gets a Start Router button (and `POST /api/free-stack/start`) for starting it by hand.
- Agents model dropdown: choose a Free AI Stack model (`reason-fast`, `reason-smart`, `reason-deep`, `local-private`), detected Ollama model or custom name. The switchboard has no Modal route; the owner approves individual jobs in OSminiAI > Free AI Stack > Cloud GPU jobs.
- Agent key lookup: workspace agents find `LITELLM_MASTER_KEY` in `.env` files across several Free AI Stack locations (override folder, OSminiAI home, next to the program, and the default install folder), and a UTF-8 byte-order mark at the start of the file no longer hides the key.
- Router failover tuning: `free-ai-stack/router/litellm_config.yaml` now uses latency-based routing with a 35-second timeout, 3 retries, and a 300-second cooldown, and NVIDIA NIM lanes time out after 8 seconds so slow replies fail over faster. `local-private` still never falls back to the cloud.
- Mini Android stays at 1.9.9; there are no Mini changes in 1.9.10.

## v1.9.9

- Free AI Stack kit, UI & workspace agents: added `free-ai-stack/` (local LiteLLM router on port 4000, agent setup playbook, installers, smoke tests, and optional Modal GPU burst), built-in `free-stack` and `setup-free-stack` skills, a Free AI Stack dashboard panel, and built-in free-model workspace agents that read workspace chat and files for context. No API keys or personal data are stored in the repository.
- Headless browser interact: added CDP Fetch network request overrides (glob/regex URL pattern to local file or inline body/status/headers), propagated `--timeout-ms` past the 30-second cap, added stale named-tab lock recovery, added `wait_enabled` clicks, and fixed direct host screenshot paths.
- Generic WebGL QA & resumable probe helpers: added segmented runs with automatic `localStorage` save/restore, `--init-script` / `--hook-js` injection with optional event counters, and a `fast-webgl` preset.
- Adapter error logging & backoff: failed `adapters run` calls now log redacted error/stderr text, and 5 consecutive instant (`<20 ms`) failures within 30 seconds trigger exponential backoff (2 s to 30 s).
- `team wake set` reliability: added `--command-json`, `--args-file`, and `--command-file` to avoid remote PowerShell quote mangling, and surfaced server error bodies on HTTP 4xx/5xx responses.
- Windows Public Wi-Fi firewall check: added a non-elevated hidden PowerShell probe (`HNetCfg.FwPolicy2`) plus warnings and fix guidance in both `osminiai doctor` and the Desktop Pair Phone banner when Wi-Fi is `Public` with Private-only port 7429 rules.
- Mini Android 1.9.9 (versionCode 9): switched the "Mini" and "Mini Team" header titles to explicit high-contrast light text on the dark navy background.

## v1.9.8

- Mini phone: Wi-Fi auto-connect. After pairing once with the QR code, the Mini Android app finds the PC on the same Wi-Fi by itself, even if the PC's address changes. Each connection attempt gives up after 20 seconds and shows the real error for each address.
- Mini phone: built-in Tailscale, off by default. Team → Pair phone has a "Connect from anywhere with built-in Tailscale" switch. When it is on, OSminiAI runs a small hidden helper (`osminiai-tailnet`), and you sign in to Tailscale in the browser. The Mini app has its own built-in Tailscale switch with a browser sign-in. It tries Wi-Fi first and uses Tailscale only when the phone is away from home. No separate Tailscale app is needed.
- The Windows and Linux downloads now include the `osminiai-tailnet` helper next to the OSminiAI program. `scripts/package-release.sh` and `scripts/package-release.ps1` build it with Go, or copy it from `OSMINIAI_TAILNET_HELPER_DIR`.
- The Mini Android app is 1.9.8 (versionCode 8) and is signed with a new release key. If you have an older Mini installed, uninstall it once, install 1.9.8, and scan the QR code again.
- Privacy cleanup: private addresses and machine names were removed from the app.

## v1.9.7

- Agents: the Team tab lists every bot OSminiAI knows about, including bots that posted or reported in through the Remote Agent Feed but were never added, each with an "Add to Team" button. A "Search agents" box and an "Add agent" button sit next to the Agents heading, and each bot card has a Remove button. Mini chat's bot list has a search box too.
- Disconnect no longer leaves a trailing comma.
- `osminiai team` client commands now respect an explicit `--home <dir>`: the saved Team connection is read from and written to `<dir>/team-client/connection.json` instead of the per-user `~/.osminiai/team-client` connection, and background outbox retries keep the same choice. Without `--home` the shared per-user connection is unchanged. Added a regression test that uses only local mock servers.

## v1.9.6

- Send up to four pictures per bot message from Mini chat or the Team tab, including by paste or drag and drop. Preview pictures in both directions. Chat history, inbox delivery and archives retain image attachments.
- Install portable Blender 5.3.1 on Linux and Windows with pinned checksums. Discovery checks more local installation folders. Custom portable installs can detect a single executable automatically.
- Approval requests stay visible across dashboard tabs, and Tools shows when an install is waiting for a decision.
- Phone invites omit loopback addresses. Windows tests use native paths and a writable timestamp handle, and the desktop test skips GUI startup on Windows.

## v1.9.5

- Menu cleanup (option A): the duplicate "Route outputs to OSminiAI" control is removed from Overview → Settings and stays in the Team tab. Agents setup and the Remote Agent Feed move into the Team tab, and Record as Skill moves from Overview into Skills. Existing element ids are unchanged, and the Overview Agents button opens the Team tab.
- Windows release packaging (`scripts/package-release.ps1`) uses sccache when it is installed, which shortens repeat release rebuilds. sccache stays optional: if it is not installed, or `OSMINIAI_NO_SCCACHE=1`, the release builds as before.

## v1.9.4

- Reliable Team posts: `osminiai team post` and other Team client commands retry with backoff for ~30s on connect errors, timeouts, and 5xx responses, honor standard proxy env vars for non-loopback targets (including Tailscale's userspace HTTP proxy), and log real redacted errors to `team-client.log`.
- Local Team outbox: posts that still cannot reach the host after ~30s are queued in `team-outbox.json` (exiting 0 with `state: "queued"`) and delivered automatically with preserved dedupe keys once the host is reachable again. Added `osminiai team outbox list` and `osminiai team outbox flush`, and updated `route_rule` so bots only fall back to chat if the host stays unreachable 10+ minutes.
- Speed: VFS snapshot rollback uses verified in-memory cached blobs and direct writes (-14% to -28% rollback time on tmpfs), and OSminiBrowser CDP uses `optimizeForSpeed: true` for PNG screenshots and skips `Storage.clearDataForOrigin` on non-http(s) origins (-3% to -12.6% wall-clock).

## v1.9.3

- Phone speech now shares the desktop Mini voice engine and logs synthesis failures in voice.log.

## v1.9.2

- Turning Route outputs to OSminiAI on for a bot, directly or through Route all, sends it one system Team message with the exact Route rule. Already-on bots are not messaged again. Wake bodies and route checks include `route_rule` while routing is on.
- `osminiai team route --all --json` lists every bot and its effective route state without changing anything, locally or remotely with the bot token through GET `/api/team/routes`.
- `osminiai team post --needs-you --question --option --approval` forwards chat questions and approval prompts to Mini. Needs-you cards are highlighted, options and typed answers reply to the post, and approval cards link back to the bot's chat. New fields are optional and older histories still load.
- Mini Android companion: Pair phone QR code with a scoped phone token, phone invite and a TTS endpoint.
- The Route rule is part of the agent instructions, join output, Connect Any Agent text and agent guide.

## v1.9.1

- Team inbox reads active history only. Clear and optional auto-clear archive conversations and attachments. Added local export, archive size, restore and confirmed permanent purge.
- Team CLI commands discover the local host without pairing and accept shared connections with no default bot.
- Windows setup manages user PATH, Desktop, Start Menu and minimized Startup shortcuts. Doctor reports PATH and VC++ runtime fixes.
- Uninstall restores backed-up Linux launchers and cleans Windows shortcuts. The Linux installer explains alternatives for macOS users.

## v1.9.0

- Team posts print confirmation, fail visibly and deduplicate retries across restarts. Check delivery with `team status` and `team sent`.
- Browser clicks return structured JSON for covered, hidden and missing elements.
- Agent guides explain how to reply once and confirm delivery.
- Route all output to Team globally or per agent. Routing defaults to off and appears in CLI and wake responses.
- Added agent installation instructions, a copyable setup prompt, non-interactive setup and JSON diagnostics for PATH, home, Team, voice and the Windows runtime.

## v1.8.9

- Mini shows and speaks the full Team reply instead of a short summary. The bubble grows to fit up to 8 lines, then pages through the rest while she speaks, and stays up until speech ends or for a reading time based on length when muted. Replies over about 4,000 characters end with "…full message in Team".

## v1.8.8

- Mini announces new Team replies and updates with optional native speech, picture previews and an in-app viewer.
- Click Mini or use the dashboard picker to message bots and local runs, see unread replies and open full cards.
- Add agent creates a reusable join code. Joining checks connectivity without collecting inbox messages and remembers the bot name.
- Added Stripe-style wake signatures, secret input by file or stdin, and the OSMINIAI_FEED_BIND listener setting.
- Mini speaks Team replies in the promo voice (Kokoro int8, downloaded on first use), with a Voice on/off toggle and a Mini voice / Windows voice choice.
- Disclaimer: Mini's promo voice needs the Microsoft Visual C++ Redistributable (x64, https://aka.ms/vs/17/release/vc_redist.x64.exe). Without it, Mini uses the Windows voice.

## v1.8.7 — 2026-12-26

- Agents now explains detection, setup, sign-in and local model status. Antigravity uses a single agy entry.
- Added Team pairing with a separate revocable credential, updates with files and optional daily totals, inboxes, replies and queued follow-ups for resumable local runs.
- Added optional local command and signed webhook wakes with named secrets, bounded retries and delivery status.
- Usage logs default to the OSminiAI home unless a directory is configured.

### Install

- Added per-user Linux and Windows installers with SHA256 verification, agent connections in the CLI and desktop, a generated CLI and MCP guide, and opt-in daily updates with rollback.
- Installers re-check a version that is already downloaded against the published SHA256SUMS.txt before switching to it, and refuse if it does not match.

## v1.8.6 — 2026-12-26

- Added opt-in local usage logs with command timings, redacted manual notes, ideas and per-bot summaries via `osminiai usage`.

## v1.8.5 — 2026-12-26