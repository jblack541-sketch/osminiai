# Changelog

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
