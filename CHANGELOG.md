# Changelog

## v1.8.4 — 2026-12-26

- **Remote Agent Feed (Tailscale / LAN).** Opt-in, off by default. A separate listener on all IPv4 interfaces (default port 7429) exposes only companion status reads, reports and clears, protected by a Bearer token. `GET`/`POST /api/companion/remote` (localhost only) controls it. The CLI accepts `--url` and `--token`, or `OSMINIAI_COMPANION_URL` and `OSMINIAI_TOKEN`.
- **Auto Port Forward.** Opt-in toggle that maps the remote feed port through UPnP, then PCP, then NAT-PMP. Mappings are renewed before expiry and deleted on disable or shutdown. `/api/companion/remote` reports `upnp_enabled`, `upnp_active`, `upnp_method`, `public_ip`, `public_url` and `upnp_error`.
- **Install Tailscale helper** in the Remote Agent Feed card when Tailscale is not detected.
- **`osminiai companion watch [--agent NAME] [--every SECS] [--file PATH | -] [-- <cmd...>]`.** Zero-token forwarding of a coding agent's plan steps, reasoning summaries and finished messages to the Desktop Mini. Default minimum gap 12 seconds (`--every`, minimum 5, or `OSMINIAI_WATCH_EVERY`); command and tool calls are not posted; near-duplicates are dropped; the latest pending update wins; a final done or error line is always sent.
- **Desktop Mini polish.** Removed the separate head bounce while talking and made the mouth animation smaller. **Connect Any Agent** is shown as a button. CLI commands automatically post plain-English work summaries, and status reports accept `thinking` or `summary`.

## v1.8.3 — 2026-12-26

- **Open local agent status feed for the Desktop Mini.** Any local script or agent can report progress to the mini agent girl with no token, on loopback only. `POST /api/companion/status` accepts JSON with a required `message` (up to 240 characters) and optional `agent`, `state` (`working`, `done`, `error`, `idle`) and `ttl_secs` (1-3600; `working` expires after 45 seconds unless refreshed, `done` and `error` default to 15 seconds, `idle` removes the entry). Up to 16 agents are tracked and the newest one speaks. `DELETE /api/companion/status` (optionally `?agent=`) or POST `{"clear":true}` clears reports, and `GET /api/companion` reports `external_active` and `external_agents`. Reports also appear in Live activity.
- **CLI.** `osminiai companion say <message> [--agent <name>] [--state <state>] [--ttl <secs>] [--url <url>] [--json]`, `osminiai companion status [--json]` and `osminiai companion clear [--agent <name>]`.
- **Auto-discovery.** The server (OSminiAI-Desktop, `osminiai ui`, `osminiai serve`) writes its live address to `~/.osminiai/desktop.json` and the workspace `.osminiai/desktop.json` on startup and removes its own files on shutdown. The CLI resolves `--url`, then `OSMINIAI_URL`, then the workspace discovery file (`OSMINIAI_HOME/desktop.json` if configured, then `./.osminiai/desktop.json`), then `~/.osminiai/desktop.json`; `OSMINIAI_USER_DIR` replaces the user-level directory.
- **MCP.** New `companion_say` tool (`message`, optional `agent`, `state`, `ttl_secs`). HTTP MCP updates the serving instance directly; stdio MCP discovers the running server like the CLI.
- **Docs.** A **Connect Any Agent** copy-paste block in the dashboard's Desktop Mini section and a new "Local agent status feed" section in `README.md`.

## v1.8.2 — 2026-12-26

- **Toggleable talking summary for the mini agent girl.** A new persisted `talking_summary` preference (default on) lives in `companion.json`. When it is on, her speech bubble shows a plain-English summary of recent AI activity, wrapped to up to 3 lines with a speech-bubble tail, and her mouth animates through closed, half-open and open frames with a small speaking bob while she is working or for about 2.5 seconds after a new summary. When it is off, the previous plain status bubble and idle pose are used. `/api/companion` reports `talking_summary`, `talking` and `speech`.
- **Talking Summary toggles.** The system tray right-click menu and the mini agent girl's right-click menu each get a checkable **Talking Summary** item, and the dashboard's Desktop Mini section gets a **Talking Summary: On/Off** button that shows her current speech.
- **Windows system tray widget control.** Left-clicking the OSminiAI system tray icon shows or hides the floating mini agent girl, and the tray tooltip shows her live summary. The tray icon is re-added when Explorer broadcasts `TaskbarCreated`, and adding it is retried if the first attempt failed, so it stays available when she starts hidden or after Explorer restarts.

## v1.8.1 — 2026-12-26

- **Parallel snapshot writes and undo.** Snapshot indexing (file reads + SHA-256 hashing), content-addressed blob writes, and undo/rollback restores now run on a small `std`-only worker pool (`std::thread::scope`, largest-first scheduling, no new dependencies). Thread count defaults to `available_parallelism()` clamped to 1..=8, stays single-threaded below 32 items, and can be overridden with `OSMINIAI_SNAPSHOT_THREADS` (`1` forces serial). On Windows (JoesPc, Windows 11, 12 logical CPUs, 5 interleaved iterations, 500/2000/5000-file workspaces) snapshots and undo were **1.63x-4.16x faster** than v1.8.0 in measured wall-clock time: cold snapshot 2.04x-2.56x, warm snapshot 2.16x-4.14x, full undo 2.67x-3.31x, sparse undo 1.63x-4.16x. Linux gains are smaller and noisier because filesystem metadata syscalls dominate there. Undo now verifies each restored blob's SHA-256 and heals a corrupt or truncated blob when good bytes are cached, otherwise failing cleanly without touching the destination file. `Vfs::open` keeps v1.8.0's eager indexing, so non-snapshot commands keep the same behavior and errors. Snapshot format is unchanged and backward-compatible with v1.8.0 snapshots in both directions.

- **Linux VROOOM opt-in.** Browser adapter runs accept `--cpu-renderer <swiftshader|vrooom|auto>` on the CLI, a `cpu_renderer` string argument in JSON and MCP browser tools, and the `OSMINIAI_CPU_RENDERER` environment variable (precedence: CLI flag > JSON arg > env var > default; invalid values fail with the valid values listed; the legacy `--swiftshader` boolean keeps meaning SwiftShader). The default stays SwiftShader on Linux with unchanged flags. Explicit `vrooom` uses the bundled VROOOM Vulkan CPU ICD when present (hardware `--gpu` still wins; missing prerequisites fall back cleanly to SwiftShader with one short stderr warning, never failing the render). `auto` picks VROOOM only on CPU-only Linux (no `/dev/dri`) with the bundled ICD and its required libraries (`libwayland-client.so.0`, `libxcb.so.1`, `libxcb-shm.so.0`) resolvable. On Windows and macOS, `vrooom`/`auto` are ignored with a stderr note and behavior is unchanged. VROOOM launches use `--use-gl=angle --use-angle=vulkan --ignore-gpu-blocklist --enable-features=Vulkan` and set `VK_ICD_FILENAMES`/`VK_DRIVER_FILES` to the absolute bundled manifest path on the browser child (browser children run with a cleared environment, so nothing leaks into SwiftShader runs). The renderer choice is part of the warm-browser pool key, so switching renderers relaunches the browser. VROOOM itself is Google's Apache-2.0 Vulkan software ICD written in Rust.
- **Bundled `vrooom/` folder (Linux x86_64 only).** The optional Linux tarball component lives next to `osminibrowser/` in `vrooom/` (`libvulkan_vrooom.so`, `vrooom_icd.json` with a relative library path, `LICENSE-VROOOM.txt`, Apache-2.0). `OSMINIAI_VROOOM_DIR` overrides the location for testing. Packaging: set `VROOOM_ICD_DIR` (plus `VROOOM_LICENSE_FILE` when the license is not alongside) in `scripts/package-release.sh` to bundle it; without the variable the script prints a note and skips VROOOM. The Windows zip never includes VROOOM, and CI adds no network downloads for it (bundling requires the prebuilt ICD).
- **New `osminiai doctor` command.** `osminiai doctor` prints a human rendering-environment report and `osminiai doctor --json` emits a stable schema: `version` plus a `graphics` object with `os`, `arch`, `hardware_gpu_detected` + evidence (Linux: `/dev/dri/renderD*` render nodes, `OSMINIAI_NO_GPU=1` still overrides), `bundled_browser`, `cpu_renderers` (`swiftshader.available`, `vrooom.installed/usable/icd_path/missing/required_libs`), `configured_cpu_renderer` (env or default), `default_cpu_renderer`, `recommended_cpu_renderer` (vrooom only when Linux + no hardware GPU + vrooom usable; on non-Linux vrooom reports not applicable), and a short AI-readable `hint`.

## v1.8.0 — 2026-12-24

- **Bundled OSminiBrowser.** OSminiAI now comes with its own in-house headless browser, OSminiBrowser, bundled on both Windows x64 (in the Windows zip under `osminibrowser/`, `osminibrowser\headless_shell.exe`) and Linux x86_64 (in the Linux tarball under `osminibrowser/`, `osminibrowser/headless_shell`). It is a Chromium-based headless browser built in-house (Windows build verified: Chromium 162.0.8237.0, ThinLTO, win64 PGO, V8 builtins PGO, unused services stripped; Linux build verified: Chromium 162.0.8239.0, ThinLTO, unused services stripped) and ships with Chromium's `LICENSE` file. macOS is not a release target and still uses system Chrome/Chromium/Edge.
- **Auto-detection.** Browser discovery now picks the bundled OSminiBrowser from an `osminibrowser/` folder next to the `osminiai` executable (`headless_shell`, or the secondary name `chrome-headless-shell`) before falling back to Chrome/Edge/Chromium, in every launch mode, unless an explicit `browser` override is set. `osminiai adapters list` reports the same binary that launches use. The bundled copy is used on both Windows x64 and Linux x86_64. macOS still uses system Chrome/Chromium/Edge.
- **Updater limit raised.** The auto-updater archive size limit went from 64 MiB to 512 MiB so future bundled Windows releases (well over 64 MiB) can self-update. (Existing v1.7.2 installs keep their old limit until they update.)

## v1.7.2

- In-page `wait_for` polling: `raf` (default) and `mutation` modes via `requestAnimationFrame` and `MutationObserver`, plus reduced CDP, telemetry, and pool reset overhead.
- Eliminated the back-to-back `serve`/`--daemon` reset stall via a site-isolated blank swap and lazy init-script reconciliation.
- Optimized headless browser flags, CDP pipelining, live-tab reuse, and daemon launch.

## v1.7.1

- Fixed `--daemon` locking, live `--tab` pool stability, `--ai-fast` GPU auto-detection, and Blender 4.2–4.5 EEVEE naming.

## v1.7.0

- Auto-detect and live-tab speed engine: per-site browser setting detection, named live tabs kept open between shots, fast in-page stable-frame hashing, and an optional warm background browser daemon. Added the native Windows `OSminiAI-Desktop` window.

## v1.6.x

- v1.6.1: AI-Native Headless Speed Mode (`--ai-fast`), cached profiles, blocked page bloat, stable-frame waits.
- v1.6.0: AI suite — compact page maps, picture checks, one-click skill recording, optional Mini approvals, and optional local Ollama help.

## v1.5.x

- Warm browser pool reuse, faster headless browser adapter, and Windows cold-start fixes with kept shader caches.

## Earlier

- v1.0–v1.4: initial kernel, VFS with snapshots, Wasm sandbox, MCP server, skills, dashboard, and headless tool adapters.
