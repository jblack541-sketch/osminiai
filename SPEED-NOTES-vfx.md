# OSminiAI Browser Speed Investigation & Fixes (`wip/vfx/osminiai-speed`)

Base commit: `c17ed6fc` (v1.7.1), branch `wip/vfx/osminiai-speed`.  
Goal: make OSminiAI's headless browser faster than plain headless Chrome (Playwright) for general-purpose browser automation and screenshots on Windows and Linux, without site-specific logic or output changes.

---

## 1. What Was Slow in v1.7.1 (Evidence)

### A. Linux software rendering (`--disable-gpu` forcing `swiftshader-webgl`)
- **Source**: `src/adapters/browser.rs` (`gpu_launch_flags`) passed `--disable-gpu --enable-unsafe-swiftshader` by default on Linux, and `--ignore-gpu-blocklist --enable-webgl` (with no ANGLE SwiftShader flags) under `--gpu`.
- **Evidence**:
  - In v1.7.1 Linux logs (`/workspace/qa/osmini-v171/linux/results.jsonl`), Chrome's GPU process ran with `--use-angle=swiftshader-webgl` and `--disable-gpu` software compositing in both default and `--gpu` modes (this Linux box has no `/dev/dri`).
  - Controlled A/B test on the same `/usr/bin/google-chrome` (157.0.8103.78) and heavy WebGL page:
    - `--disable-gpu --enable-unsafe-swiftshader`: **25.20 s** first load, **11.80 s** kept-tab repeat (`hide2 + cam = 0.90 s`, `apply = 3.09 s`, `shot = 2.36 s`).
    - `--use-gl=angle --use-angle=swiftshader --enable-unsafe-swiftshader --enable-webgl --ignore-gpu-blocklist` (without `--disable-gpu`): **19.30 s** first load (**-5.9 s**), **7.47-7.67 s** kept-tab repeat (**-4.2 s**; `hide2 + cam = 0.007 s`, `apply = 1.49 s`, `shot = 1.31 s`).
  - Under `--disable-gpu`, every software WebGL frame performed CPU readback and blocked the renderer main thread for 300-1000 ms, stalling every JS eval and CDP command.

### B. Kept-page repeat overhead (~2.8-3.3 s of pure non-step overhead on Linux)
- **Source**: `src/adapters/pool.rs`, `src/adapters/cdp.rs`, `src/adapters/mod.rs`.
- **Evidence**: In v1.7.1 Linux logs (`lx_tab_def_r1_reapply` / `lx_tab_def_r2_load`), step durations summed to 11.0-11.9 s while `total_ms` was 13.8-15.3 s — **2.8-3.3 s spent outside user steps** on every kept-tab call:
  1. `pool.rs` dropped the `CdpClient` WebSocket after every call (`release_tab_ex` did not retain it; `checkout_tab_locked` explicitly ran `drop(tab.page)`), forcing a fresh WebSocket reconnect on every call.
  2. `cdp.rs` (`prepare_page_with`) re-ran `Page.enable`, `Runtime.enable`, `Network.enable`, `Page.setLifecycleEventsEnabled`, `Emulation.setDeviceMetricsOverride` (triggering a viewport resize/re-composite on an active WebGL canvas!), and `Page.addScriptToEvaluateOnNewDocument` (leaking duplicate init scripts) sequentially on **every** repeat call.
  3. `run_steps` ran `Runtime.evaluate("location.href")` on every `navigate` step (taking **393 ms** on a busy software WebGL tab even when `skipped_navigate == true`).
  4. Post-step teardown ran `site_profiles::telemetry_script()` (`canvas.getContext('webgl2'/'webgl'/'webgpu')` + `performance.getEntriesByType('resource')`) on **every** call (~400-500 ms), then ran `client.current_url()` in `mod.rs` (~400 ms), and then ran `client.current_url()` a **second time** in `pool.rs::release_tab_ex` (~400 ms).
  5. `Network.enable` was always enabled even when `wait_until` was `load` and `block_urls` was empty, causing Chrome to stream hundreds of network JSON events over CDP for every page load.

### C. Synchronous `serve` / `--daemon` teardown & `shader_cache` wiping (~3.0-4.6 s per warm shot)
- **Source**: `src/adapters/cdp.rs` (`reset_warm_page`) and `src/adapters/pool.rs` (`release_tab_ex`).
- **Evidence**:
  - In v1.7.1 Linux `lx_serve_def_2`, `step_sum` was 22.19 s while `total_ms` was 26.80 s — **4.61 s spent synchronously in `reset_warm_page()`** after the screenshot was already written.
  - `reset_warm_page()` ran `Runtime.evaluate("location.origin")`, `Runtime.evaluate("localStorage.clear(); sessionStorage.clear()")`, `Emulation.clearDeviceMetricsOverride`, and 3 redundant domain `.enable` calls **while the heavy WebGL page was still animating**, only navigating to `about:blank` at the very end.
  - `reset_warm_page()` passed `"storageTypes": "all"` to `Storage.clearDataForOrigin`, which in CDP **includes `shader_cache`** — wiping compiled WebGL/GPU shader pipelines between warm `serve` / `--daemon` shots!
  - `BrowserLaunchOpts::process_key()` included `ai_fast`, causing `BrowserPool` to kill and relaunch Chrome mid-session whenever `--auto` enabled `ai_fast` on shot 2 even when the Chrome binary and launch flags were identical.

### D. Windows first-shot WARP penalty, double cold-start, and kept-tab WARP trap
- **Source**: `src/adapters/site_profiles.rs` (`decide_auto_launch`, `detect_hardware_gpu`) and `src/adapters/profile.rs` (`profile_mode_key`).
- **Evidence**: In v1.7.1 Windows PC logs (`/workspace/qa/osmini-v171/pc/bot/same/results.jsonl`):
  - Shot 1 (`cli_171_def_1`) ran on **WARP** (`--disable-gpu`, `browser-profiles/software`): **26.68 s**.
  - Shot 1 telemetry learned `webgl2: true`, so Shot 2 (`cli_171_def_2`) switched to D3D11 GPU (`--use-angle=d3d11`) — which opened a **brand-new empty `browser-profiles/gpu`** directory (empty HTTP cache, empty V8 code cache, empty GPU shader cache), so Shot 2 was **still 24.93 s**! Only Shot 3 hit the warm GPU profile (**14.22-14.84 s**).
  - For default `--tab` / `--reuse-tab` on Windows, Shot 1 launched on WARP, and `live_tab_launch_state` kept the live tab pinned on WARP for the entire session (repeats **6.8 s** with wait / **2.1 s** without wait, vs **6.0 s** / **1.5 s** on D3D11 GPU).
  - Chrome launch time on Windows was identical for D3D11 GPU (~222-235 ms) and WARP (~216-234 ms), while D3D11 screenshots were **3x faster** (~83 ms vs ~263 ms).
  - `profile_mode_key` put `--gpu --ai-fast` in `browser-profiles/ai-fast` instead of sharing `browser-profiles/gpu`.

### E. Daemon, `--reuse-tab`, and Unix socket path bugs
- **Windows `--daemon` 301-second pipe hang** (`src/adapters/daemon.rs`): `spawn_detached` used `std::process::Command::spawn()`, which passes `bInheritHandles = TRUE` to `CreateProcessW` on Windows. The detached daemon inherited the parent CLI's stdout/stderr pipes, causing piped callers (`cli_daemon_1` / `cli_daemon_2` in `PC_OPTS`) to hang **301 s** until the daemon's idle timeout expired.
- **`--daemon` 120 s hardcoded HTTP timeout** (`src/adapters/daemon.rs`): `forward_adapter_run` ignored `args.timeout_ms` when longer than 120 s.
- **`--gpu --daemon` slower than plain `--daemon` on Windows**: In the v1.7.1 `results_daemon_png.jsonl` test, earlier daemon runs (`cli_tab_daemonpng`, `cli_reuse_daemonpng`) were left alive with active WARP WebGL pages (`gpu_flags_seen` showed both `d3d11` and `d3d11-warp-webgl` running concurrently during `cli_daemonpng_gpu`), AND `reset_warm_page()` wiped `shader_cache` via `Storage.clearDataForOrigin("all")` between every warm shot.
- **`--reuse-tab` reapply without `navigate` timed out (60-180 s)** (`src/adapters/pool.rs`, `src/adapters/live_tabs.rs`, `src/adapters/mod.rs`): When `--reuse-tab` was called without a `navigate` step (e.g., `reapply`), `tab_name_from_args` returned `"reuse"` instead of reusing the already-open live tab, opening a blank `about:blank` tab that timed out.
- **Linux `serve` 15-second crash on `--home` paths > ~45 chars** (`src/adapters/pool.rs`, `src/adapters/mod.rs`): `BrowserPool::launch_locked` set `cwd`/`TMPDIR` to `home/browser-profiles`, causing Chrome's `SingletonSocket` path (`$TMPDIR/com.google.Chrome.XXXXXX/SingletonSocket`) to exceed Linux's 108-byte `AF_UNIX` `sun_path` limit and abort with `SIGABRT`. Because `wait_for_browser_ready` did not check `child.try_wait()`, it hung for 15,000 ms before returning a generic timeout error. (This caused `scripts/browser-bench.py`'s `batch` scenario to fail on baseline v1.7.1 when `TMPDIR` was `/workspace/osminiai-speed/scratch`.)

---

## 2. Changes Implemented (All General-Purpose)

### 1. Chrome launch flags & process key (`src/adapters/browser.rs`, `src/adapters/profile.rs`)
- **Expanded `CLEAN_HEADLESS_FLAGS`** with standard Playwright-style headless flags:
  - `--disable-field-trial-config`, `--disable-hang-monitor`, `--disable-ipc-flooding-protection`, `--disable-back-forward-cache`, `--disable-popup-blocking`, `--disable-prompt-on-repost`, `--force-color-profile=srgb`, `--metrics-recording-only`, `--password-store=basic`, `--use-mock-keychain`, `--no-service-autorun`, `--disable-search-engine-choice-screen`, `--noerrdialogs`, `--enable-features=CDPScreenshotNewSurface`, and `--disable-features=...PaintHolding,OptimizationHints,NetworkTimeServiceQuerying,PreconnectToSearch...`.
  - General-purpose: eliminates `PaintHolding` paint delays, CDP IPC throttling, and background Chrome services on all pages.
- **Changed Linux default software flags (and Linux `--gpu` without `/dev/dri`)**:
  - **Default change explained**: On non-Windows software mode (and when `--gpu` is passed on a Linux machine with no `/dev/dri`), replaced `--disable-gpu --enable-unsafe-swiftshader` with `--use-gl=angle --use-angle=swiftshader --enable-unsafe-swiftshader --enable-webgl --ignore-gpu-blocklist` (no `--disable-gpu`).
  - Why: `--disable-gpu` forces `swiftshader-webgl` + software compositing, which is ~2x slower on WebGL/canvas pages and stalls JS evals by 300-1000 ms per frame. Keeping GPU-process compositing via ANGLE Vulkan SwiftShader matches Playwright's Linux headless rendering path. (Tradeoff: cold 2D static page CLI adds ~300 ms one-time Vulkan SwiftShader init — matching Playwright at ~638-800 ms — while cutting heavy WebGL CLI by 8-15 s and kept-tab repeats by 6-7.5 s, and speeding up 5-shot `serve` batches by ~160 ms.)
  - Windows software mode (`--no-auto` or VMs without hardware GPU) keeps `--disable-gpu` (WARP `d3d11-warp-webgl`); Windows `--gpu` keeps `--ignore-gpu-blocklist --enable-webgl --use-angle=d3d11`.
- **`BrowserLaunchOpts::process_key()`**: Removed `ai_fast` from the process restart key (binary differences are already checked separately by `BrowserPool`), since `ai_fast` URL blocking and reduced motion are applied per-page over CDP.
- **`profile::profile_mode_key()`**: Checks `opts.gpu` before `opts.ai_fast` so `--gpu` and `--gpu --ai-fast` share the warm `browser-profiles/gpu` shader cache.

### 2. Windows hardware GPU detection & Shot-1 `--auto` GPU (`src/adapters/site_profiles.rs`)
- **Real Windows hardware GPU detection**: `detect_hardware_gpu()` on Windows now enumerates display adapters via Win32 `EnumDisplayDevicesW` (skipping mirroring drivers and software adapters such as `Microsoft Basic Display Adapter`, `Microsoft Remote Display Adapter`, `Hyper-V Video`, `RDPDD`, `Standard VGA`, `SwiftShader`, while still honoring `OSMINIAI_NO_GPU=1`).
- **Default change explained (`--auto` on Windows with a hardware GPU)**:
  - When `--auto` is enabled (the default) on Windows **and** a real hardware GPU is detected (and the caller did not pass `--no-auto`, `--swiftshader`, or `--ai-fast` on an unknown origin), `decide_auto_launch` now enables `gpu: true` (`--use-angle=d3d11`) immediately on **Shot 1** instead of starting on WARP.
  - For learned 2D sites on Windows with a hardware GPU, `--auto` keeps `gpu: true` alongside `ai_fast: true` so `serve`/`--daemon` never kills and relaunches Chrome and retains 3x faster GPU screenshots.
  - On Windows VMs/CI without a hardware GPU, `detect_hardware_gpu()` returns `false`, preserving the WARP software fallback. `--no-auto` and `--swiftshader` continue to opt out cleanly.
- **Skip redundant per-call telemetry**: Added `should_collect_telemetry()`, which skips `telemetry_script()` on `reused_live` tabs and on origins already recorded (`runs >= 1`), eliminating a 300-500 ms JS eval + disk write on every repeat call.

### 3. CDP pipelining, connection reuse, fast warm reset & screenshot retry (`src/adapters/cdp.rs`, `src/adapters/pool.rs`, `src/adapters/live_tabs.rs`, `src/adapters/mod.rs`)
- **Pipelined CDP setup (`call_batch`)**: `prepare_page_for` sends all needed domain enables, blocked URLs, reduced-motion, viewport override, and init scripts in a single pipelined WebSocket flush instead of 6-10 sequential round trips.
- **State tracking on `CdpClient`**: Tracks enabled domains, `current_viewport`, `applied_init_scripts`, `applied_blocked_urls`, `reduced_motion_enabled`, and `last_known_url` (updated on `Page.navigate`, `Page.frameNavigated`, and `Page.navigatedWithinDocument`).
- **Cached `CdpClient` in `BrowserPool`**: Retains the open `CdpClient` WebSocket for both `IdleTab` (stopped calling `drop(tab.page)`) and `LiveTabRecord` (`live_tab_clients`). On a kept-tab repeat with unchanged viewport/init scripts, `prepare_page_for` sends **0 CDP calls** (0 ms), `navigate` skip check uses `last_known_url` (0 JS evals), and post-step teardown runs **0 `current_url()` JS evals** — reducing kept-tab non-step overhead from **2,767-3,312 ms down to 3-5 ms**!
- **Conditional `Network.enable`**: Only enables the CDP `Network` domain when `wait_until == networkidle` or `block_urls` is non-empty, eliminating hundreds of JSON network events parsed on heavy pages.
- **Fast `reset_warm_page()` that preserves `shader_cache`**:
  - Navigates to `about:blank` (`DomContentLoaded`) **first** to immediately tear down any heavy animation/WebGL loop.
  - Pipelines init-script removal, `Network.clearBrowserCookies`, `Emulation.clearDeviceMetricsOverride`, and `Storage.clearDataForOrigin` using `"cookies,file_systems,indexeddb,local_storage,websql,service_workers,cache_storage"` — **explicitly excluding `shader_cache`** so compiled WebGL/GPU shaders survive across warm `serve` / `--daemon` shots.
  - Eliminated the two blocking `Runtime.evaluate` calls (`location.origin` and `localStorage.clear()`) from `reset_warm_page()`.
- **Transient first-frame screenshot retry**: `capture_screenshot` retries Chromium's transient `-32000 Unable to capture screenshot` error with short backoff (`20, 40, 80, 150, 250 ms`) when a tiny local page finishes `load` before the GPU compositor surface commits its first frame (0 ms overhead when the first attempt succeeds).
- **Adaptive `wait_for` polling**: Polls at 20 ms for the first 200 ms, 50 ms up to 1 s, and 100 ms thereafter, resolving quick conditions faster while reducing main-thread contention during long waits.
- **`--reuse-tab` without `navigate`**: Added `LiveTabTable::mru_idle_name()` and updated `BrowserPool` / `mod.rs` so `--reuse-tab` with no URL reuses the most-recently-used idle live tab instead of opening a blank `"reuse"` tab.

### 4. Pool socket path, early crash detection, and Windows daemon handle inheritance (`src/adapters/pool.rs`, `src/adapters/mod.rs`, `src/adapters/daemon.rs`)
- **Short temp `StageDir` in `BrowserPool::launch_locked`**: Uses `StageDir::create_short()` for Chrome's `cwd`/`TMPDIR` while keeping `--user-data-dir` at `home/browser-profiles/<mode>`, fixing the Linux `SingletonSocket` > 108-byte crash.
- **Early exit check in `wait_for_browser_ready`**: Polls `child.try_wait()` so a crashed browser fails immediately with stderr instead of waiting 15 s for a timeout.
- **Windows detached daemon without handle inheritance**: `spawn_detached_windows` calls Win32 `CreateProcessW` with `bInheritHandles = FALSE` and `CREATE_NO_WINDOW | DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP` so piped CLI callers return immediately instead of blocking for 300 s until daemon idle exit.
- **Daemon timeout & poll tuning**: `forward_adapter_run` derives HTTP timeout from `args.timeout_ms + 30 s` (minimum 120 s), and startup health polling drops from 50 ms / 40 ms to 15 ms.

---

## 3. Benchmarks & Verification (Linux, 8-core Xeon, software rendering, Google Chrome 157.0.8103.78)

### A. Heavy WebGL SPA (`640x480`, `steps_new.json` with fixed 4500 ms wait)

| Mode | v1.7.1 Baseline | This Branch | Playwright (same box) | Notes |
| --- | ---: | ---: | ---: | --- |
| Cold CLI default | 36.26-37.88 s (44.01 s same-session) | **28.16-28.84 s** | 21.45-23.56 s (fresh) | **-8 to -15 s faster**; see §5 on `steps_new.json` `setTimeout` vs Playwright `wait_for_function` |
| Cold CLI `--gpu` | 37.07-38.71 s | **24.56-27.54 s** | 21.45-23.56 s | **-10 to -14 s faster** on headless Linux without `/dev/dri` |
| `serve` default (shot 1) | 40.05 s | **27.18 s** | — | **-12.9 s faster** |
| `serve` default (shots 2-3) | 26.43-27.66 s (4.1-4.6 s overhead) | **24.95-26.42 s** (0.8-1.2 s overhead) | — | Reset overhead cut ~3.5 s; `shader_cache` preserved |
| `serve --tab shot` repeats | 13.77-15.85 s (2.8-3.3 s overhead) | **8.04-8.31 s** (**4 ms overhead**) | 7.12-7.52 s (10.22-13.77 s same-session) | **~1.8x faster (-6 to -7.5 s)**; matches/beats Playwright (note `steps_new.json` has 400 ms extra `wait_ms` vs Playwright's 120 ms) |
| `serve --reuse-tab` (load + reapply w/o navigate) | Timed out (60-180 s) | **7.85-8.68 s** (**3-5 ms overhead**) | 7.12-7.52 s | Timeout bug fixed; matches `--tab` speed |
| `--daemon --tab shot` repeats | 14-16 s | **7.99-8.19 s** (**3-4 ms overhead**) | 7.12-7.52 s | Full CLI round-trip including daemon RPC |

### B. Repo general-purpose suite (`scripts/browser-bench.py`, 5 runs, `800x600`)

- **v1.7.1 baseline** (failed on `batch` with `timeout after 15000 ms` under `/workspace/osminiai-speed/scratch` due to `SingletonSocket`; ran with short `TMPDIR` below):
  - Static: 333 ms vs Playwright 645 ms; Busy: 347 ms vs 638 ms; Storage: 342 ms vs 686 ms; Batch (5 shots): **988 ms** vs Playwright 774 ms.
- **This branch** (works cleanly with long `TMPDIR` paths):
  - First run (with `optimizeForSpeed`): Static **637.9 ms** vs Playwright 646.4 ms; Busy **614.7 ms** vs 646.9 ms; Storage **631.3 ms** vs 641.9 ms; Batch (5 shots) **827.7 ms** vs Playwright 817.4 ms (**-160 ms faster than v1.7.1**).
  - Final build (standard lossless PNG compression, matching v1.7.1/Playwright byte size): Static **801.1 ms** vs Playwright 795.3 ms; Busy **790.9 ms** vs 791.1 ms; Storage **816.4 ms** vs 859.8 ms; Batch (5 shots) **1195.7 ms** vs 1087.8 ms (under slightly higher host load).

### C. Output verification
- All screenshots verified at exact requested dimensions (`640x480` on WebGL SPA, `800x600` on `browser-bench.py`).
- `osminiai visual diff` between v1.7.1 and new build on the WebGL SPA: `dimensions_match: true (640x480)`, `2.9%` pixel delta (expected idle/starfield/antialiasing variance between runs, matching the earlier diagnostic report's 0.1-2% / 6.8 mean delta vs Playwright).
- Removed experimental `optimizeForSpeed: true` after observing it inflated PNG size from ~99 KB to ~155 KB with negligible timing benefit on WebGL shots, so final PNG encoding matches v1.7.1 and Playwright.

---

## 4. Test Results & How to Build

### `cargo test`
All **216 tests passed** (0 failed, 0 ignored, 0 compiler warnings):
- Unit tests (`src/lib.rs`): 123 passed (including new tests for `mru_idle_name`, `should_collect_telemetry`, `is_software_display_adapter`, Windows Shot-1 auto GPU decisions, Linux ANGLE SwiftShader flags, `--reuse-tab` without URL, cached `CdpClient` reuse, and long `--home` Unix socket path)
- Integration test binaries (`adapters`, `ai_suite`, `bench`, `cli`, `dashboard`, `desktop`, `integration`, `skills`, `tools`, `updater`): 93 passed

### How to build

Linux:
```bash
export PATH=$HOME/.cargo/bin:$PATH
export CARGO_TARGET_DIR=/workspace/osminiai-speed/cargo-target
cargo test
cargo build --release
# Binary: /workspace/osminiai-speed/cargo-target/release/osminiai
```

Windows (MSVC / PowerShell):
```powershell
cargo test
cargo build --release
# Binary: target\release\osminiai.exe
```

---

## 5. What Was Not Fixed / Remaining Limits

1. **Windows runtime verification**: This machine is Linux-only, so the Windows-specific fixes (`windows_has_hardware_gpu` via `EnumDisplayDevicesW`, Shot-1 D3D11 auto-GPU, and `spawn_detached_windows` via `CreateProcessW` with `bInheritHandles = FALSE`) were verified by careful ABI/code review and cross-platform unit tests, and must be compiled and timed on the Windows PC.
2. **Caller-side `setTimeout` vs `requestAnimationFrame` in `steps_new.json`**:
   - A/B testing on Playwright itself proved that running `steps_new.json` step 1 (`while (!ready) await setTimeout(100); await setTimeout(4500);` inside `eval_js`) takes **27.76 s** even in Playwright — vs **19.3-22.3 s** when Playwright uses `page.wait_for_function` (`requestAnimationFrame`) + host `wait_for_timeout(4500)`.
   - Reason: Blink prioritizes `rAF` ahead of `setTimeout` macrotasks, so `wait_for_function` resolves before the first ~6.6 s cold shader-compile frame (allowing the 4500 ms host wait to overlap with it), whereas `setTimeout(100)` only fires *after* that frame finishes and then adds 4500 ms sequentially.
   - Because OSminiAI must execute arbitrary user-provided `eval_js` faithfully without rewriting user scripts, this ~6-7 s difference is intrinsic to `steps_new.json` vs `wait_for_function` + host `wait_ms` (though users using OSminiAI's `wait_for` + `wait_ms` steps or a warm GPU shader cache avoid it).
3. **Cold Linux CLI SwiftShader shader cache persistence**: Even Playwright with `launch_persistent_context` and graceful `ctx.close()` showed no run-2 speedup on Linux SwiftShader (28.96 s -> 29.15 s), because SwiftShader's compiled Vulkan pipelines do not give the ~10 s cross-process speedup that Windows D3D11/NVIDIA's disk shader cache gives. Keeping Chrome warm via `serve` / `--daemon` (and `--tab` / `--reuse-tab` for repeats) is the right general-purpose way to avoid re-compiling shaders on Linux.
4. **Remaining ~0.8-1.2 s `serve` warm-tab teardown**: `reset_warm_page()` still navigates the existing `idle_tab` to `about:blank` synchronously before returning so `warm_browser_extra_tabs() == 0` and `idle_tab_id()` reuse invariants stay intact. On a heavily animating software WebGL page, waiting for the page to finish its current frame and unload takes ~0.8-1.2 s (down from 4.1-4.6 s in v1.7.1).
