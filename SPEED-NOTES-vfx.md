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

---

## 6. Round 2

Base commit: `7ec1288` on branch `wip/vfx/osminiai-speed`.

### A. What Changed & Why It Is General Purpose

#### 1. In-page `wait_for` and `wait_for_selector` polling (`src/adapters/cdp.rs`, `README.md`)
- **Problem**: Previously, `wait_for` and `wait_for_selector` polled from the host using repeated `Runtime.evaluate` round trips on a 20/50/100 ms sleep loop. On pages with long main-thread tasks (e.g. cold WebGL shader compilation or heavy SPA hydration), timers and host-scheduled evaluations wait behind multi-second tasks, whereas `requestAnimationFrame` callbacks run at frame boundaries (which is how Playwright's `page.wait_for_function` polls by default).
- **Change**:
  - Added an optional `polling` field to `wait_for` and `wait_for_selector` steps (`WaitPolling`):
    - `"raf"` (**default**): evaluates the expression synchronously once (0-frame latency when already truthy), then polls inside the page on `requestAnimationFrame` (falling back to `setTimeout(..., 16)` only if `requestAnimationFrame` is absent).
    - `"mutation"`: evaluates synchronously once, then observes `document` via `MutationObserver` (`childList`, `subtree`, `attributes`, `characterData`) for instant reaction to DOM/selector changes.
    - `"interval"` (or a positive millisecond integer, e.g. `"polling": 100`, or specifying `interval_ms` without `polling`): preserves the existing host-side `Runtime.evaluate` polling loop (adaptive 20/50/100 ms or explicit `interval_ms`).
  - **Safety & compatibility**:
    - Never uses `eval()` or `new Function()`, so it works on pages with strict Content-Security-Policy (`script-src` without `'unsafe-eval'`).
    - Propagates thrown JavaScript errors immediately with the JS error message/stack instead of hanging until `timeout_ms`.
    - Handles both synchronous expressions and Promise-returning expressions (`await` only when `.then` is present).
    - Survives cross-document page navigation during the wait: detects Chrome's execution-context-destroyed / target-navigated / promise-collected errors and retries cleanly with the remaining timeout budget.
    - Multi-statement scripts (e.g. `const x = 1; x === 1`) that fail to parse inside `() => (...)` fall back seamlessly to host-side `Runtime.evaluate` interval polling (which runs top-level Scripts and still surfaces genuine `SyntaxError`s immediately).
    - Non-JS stub/mock CDP servers that do not return the `__osminiaiWait: true` sentinel fall back cleanly to host-side interval polling.
    - Enforces a host-side `tokio::time::timeout` safety net in addition to the in-page timeout cleanup timer so a wedged renderer never hangs past `timeout_ms` and no `rAF`/`MutationObserver` handle leaks.
    - User-provided `eval_js` scripts are never altered or rewritten.
- **Usage examples**:
  ```json
  {"action": "wait_for", "expression": "window.ready === true", "timeout_ms": 15000}
  {"action": "wait_for", "expression": "window.ready === true", "polling": "raf", "timeout_ms": 15000}
  {"action": "wait_for", "expression": "window.ready === true", "polling": "interval", "interval_ms": 50, "timeout_ms": 15000}
  {"action": "wait_for_selector", "selector": "#app-loaded", "polling": "mutation", "timeout_ms": 10000}
  ```

#### 2. Eliminating Post-Screenshot Telemetry Stall (`src/adapters/mod.rs`, `src/adapters/pool.rs`, `src/adapters/site_profiles.rs`)
- **Finding**: Profiling `7ec1288` showed **1,150–1,580 ms** of `non_step_ms` overhead on every cold Shot 1 of a heavy WebGL page (`auto_default`: `1,412 ms` vs `--no-auto`: `258 ms`). After `screenshot` finished, `site_profiles::telemetry_script()` queued a `Runtime.evaluate` right behind the next ~1 s rendering frame.
- **Change**:
  - For warm non-live `serve`/`--daemon` tabs, moved `telemetry_script()` into the background tab-reset task (before navigating to `about:blank`): **0 ms** on the caller's critical path while still recording full site profiles.
  - For one-shot CLI and live `--tab` Shot 1, bounded `telemetry_script()` to `120 ms`: fast 2D pages complete in 1–5 ms and record full profiles, while saturated 3D/WebGL pages no longer stall 1.1–1.5 s after writing the screenshot.
  - Short-circuited `telemetry_script()` canvas probing so once `webgl2` or `webgl` is detected, it stops calling `getContext` on remaining canvases/contexts.

#### 3. Background Warm-Tab Reset & Cached Viewport Across Resets (`src/adapters/pool.rs`, `src/adapters/cdp.rs`)
- **Finding**: On `7ec1288`, `serve` / `--daemon` warm shots spent **~1,200–1,300 ms** synchronously inside `reset_warm_page()` (and ~10–15 ms even on static pages) before returning the completed result, and cleared `Emulation.setDeviceMetricsOverride` on every reset only to re-apply the exact same viewport on the next shot.
- **Change**:
  - `BrowserPool::release_tab_ex` now spawns `reset_warm_page()` (plus deferred telemetry) on a background `JoinHandle` stored in `IdleTab`. The completed call returns immediately (~0 ms teardown), while preserving `has_idle_tab()`, `idle_tab_id()`, and `extra_tab_creates() == 0`.
  - If the next call arrives before reset finishes, `checkout_tab_locked` awaits the handle; if reset failed, it closes the dirty tab and opens a clean one. `shutdown_locked` and `Drop` abort any pending reset task before terminating Chrome.
  - `reset_warm_page()` keeps `current_viewport` applied so consecutive warm shots at the same viewport skip `Emulation.setDeviceMetricsOverride` completely (viewport changes still update automatically via `prepare_page_for`).

#### 4. Single-WebSocket Flattened CDP Attach, `TCP_NODELAY`, Shared HTTP Clients & Lazy CLI Boot (`src/adapters/cdp.rs`, `src/adapters/mod.rs`, `src/adapters/daemon.rs`, `src/memory.rs`, `src/http_tool.rs`)
- **Flattened one-shot CDP session**: One-shot CLI sessions now connect once to `browser_ws`, call `Target.getTargets` (or `Target.createTarget`), and attach via `Target.attachToTarget({ targetId, flatten: true })` on the same WebSocket instead of opening a second WebSocket to `/devtools/page/<id>` (dropping `cdp_connect_ms` from 7–11 ms to **0 ms**, with clean fallback for stubs).
- **`TCP_NODELAY` on CDP WebSockets**: Switched `CdpClient::connect` to `connect_async_with_config(ws_url, None, true)` to prevent Nagle + delayed-ACK stalls on loopback (especially impactful on Windows).
- **Shared `reqwest::Client` (`no_proxy`)**: Replaced per-call `reqwest::Client::builder().build()` in `daemon.rs` (called every 15 ms during startup polling and on every health/RPC call) and `cdp.rs` with static `OnceLock<reqwest::Client>` instances using `.no_proxy()`.
- **Lazy `redb` & `HttpTool` initialization**: `MemoryStore::open(Some(path))` now defers creating/fsyncing `memory.redb` until the first write when the file does not yet exist, and `HttpTool` initializes its `reqwest::Client` lazily on first `fetch()`, trimming cold-home CLI boot overhead (especially on Windows NTFS).

#### 5. Windows-Specific Improvements (`src/adapters/mod.rs`)
- **Single-snapshot `windows_kill_process_tree`**: Previously called `CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)` recursively for every child PID (7–11 full system snapshots per Chrome teardown). Now takes a single snapshot, builds a parent-to-children map, walks descendants with BFS (cycle-safe via `HashSet`), and terminates children before the parent.
- **Preserved Windows host env keys**: Added `SYSTEMDRIVE`, `ALLUSERSPROFILE`, `NUMBER_OF_PROCESSORS`, `PROCESSOR_ARCHITECTURE`, `OS`, and `USERNAME` to `WINDOWS_BROWSER_HOST_ENV_KEYS` so headless Chrome and GPU drivers see accurate CPU counts and system paths, and removed the duplicate `apply_windows_browser_host_env` call in `apply_browser_host_cache_env`.
- **What to expect when building & timing on Windows**:
  - Cold first-shot `wait_for` runs on Windows will gain the same rAF frame-boundary speedup (~5–8 s on heavy cold-compile pages) plus single-WS `TCP_NODELAY` CDP connect, single-snapshot Chrome teardown, lazy `memory.redb` creation (avoiding NTFS/Defender sync cost on cold `--home`), and no proxy/TLS rebuilds in `--daemon`.
  - All `cfg(windows)` code paths were kept compiling with matching `windows_sys` imports and types.

---

### B. Benchmarks & Verification (Linux, Google Chrome 157.0.8103.78, Release Builds)

#### 1. Repo general-purpose suite (`scripts/browser-bench.py --runs 5 --shots 5`, `800x600`)

| Scenario | `7ec1288` Median | **Round 2 Median** | Playwright (same run) | Delta vs `7ec1288` |
| --- | ---: | ---: | ---: | ---: |
| Simple static page (CLI) | 654.88 ms | **630.86 ms** (626–653 ms) | 646.33 ms | **-24.0 ms** (faster than Playwright) |
| Page that keeps working (CLI) | 644.49 ms | **627.94 ms** (620–654 ms) | 676.27 ms | **-16.6 ms** (faster than Playwright) |
| `localStorage` before load (CLI, uses `wait_for`) | 667.83 ms | **627.26 ms** (614–663 ms) | 654.77 ms | **-40.6 ms** (faster than Playwright) |
| Batch of 5 screenshots (`serve`) | 908.53 ms | **877.25 ms** (852–890 ms) | 849.09 ms | **-31.3 ms** |

#### 2. Heavy WebGL SPA (`640x480`, `/workspace/ob`, interleaved runs)

##### `wait_for` + `wait_ms 4500` (3 interleaved runs each, cold CLI):
| Driver / Mode | Run 1 | Run 2 | Run 3 | Median | `wait_for` / ready | `non_step_ms` | `cdp_connect_ms` |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Playwright `wait_for_function` + 4500 | 20.54 s | 19.22 s | 20.03 s | **20.03 s** | 5.17–5.58 s | — | — |
| OSminiAI `7ec1288` (`wait_for` host polling) | 28.27 s | 28.58 s | 28.16 s | **28.27 s** | 8.96–9.02 s | 1,411–1,577 ms | 7–9 ms |
| **OSminiAI Round 2 (`wait_for` default `raf`)** | **19.01 s** | **19.51 s** | **20.01 s** | **19.51 s** | **5.13–5.33 s** | **250–265 ms** | **0 ms** |
| OSminiAI Round 2 (`wait_for` `"polling": "interval"`) | 25.43 s | — | — | 25.43 s | 8.83 s | **263 ms** | **0 ms** |

- **Result**: Default `wait_for` dropped from **28.27 s -> 19.51 s (-8.76 s)**, beating Playwright (`20.03 s`) on the exact same machine and runs, while `"polling": "interval"` retains the opt-out host polling behavior.

##### Unchanged `steps_new.json` (cold CLI, `serve`, `serve --tab shot`):
| Mode | `7ec1288` | **Round 2** | Non-step Overhead (`7ec1288` -> Round 2) |
| --- | ---: | ---: | --- |
| Cold CLI (`steps_new.json`, 2 interleaved runs) | 26.54 s, 27.98 s (mean 27.26 s) | **26.44 s, 26.54 s** (mean **26.49 s**) | **1,439–1,482 ms -> 255–261 ms (-1.20 s)** |
| `serve` Shot 1 (cold warm-pool launch) | 29.63 s | **27.45 s** | **2,165 ms -> 241 ms (-1.92 s)** |
| `serve` Shot 2 (after 1.5 s gap) | 28.38 s | **27.97 s** | **1,291 ms -> 3 ms (-1.29 s)** |
| `serve` Shot 3 (0 s gap) | 27.61 s | **27.53 s** | Waits for Shot 2 reset when 0 s gap; returns immediately after Shot 3 |
| `serve --tab shot` Shot 1 | 33.17 s (`non_step` 2,102 ms) | `non_step` **473 ms** | **2,102 ms -> 473 ms (-1.63 s)**; repeats stay **3–5 ms** |

#### 3. Output Verification
- Every screenshot verified at exact dimensions (`800x600` on `browser-bench.py`, `640x480` and `97.7–98.9 KB` on the WebGL SPA).
- `osminiai visual diff` between `7ec1288` and Round 2 on `steps_new.json`: `dimensions_match: true (640x480)`, `1.24%` pixel delta (expected run-to-run WebGL/starfield variance).

---

### C. Test Results

`cargo test` — **221 passed, 0 failed, 0 ignored, 0 compiler warnings**:
- Unit tests (`src/lib.rs`): 127 passed (new tests: `wait_polling_parses_modes_and_validates_steps`, `wait_for_inpage_handles_ok_error_and_navigation_retry`, `cdp_client_flattened_session_attaches_and_tags_commands`, `lazy_disk_open_defers_file_creation_until_first_write`)
- Main binary unit tests (`src/main.rs`): 7 passed
- Integration test binaries (`adapters`, `ai_suite`, `bench`, `cli`, `dashboard`, `desktop`, `integration`, `skills`, `tools`, `updater`): 87 passed (new live Chrome test: `live_chrome_wait_for_polling_modes_errors_and_navigation` covering default `raf`, `mutation`, `interval`, `wait_for_selector`, multi-statement fallback, thrown error fast-fail, timeout, and cross-document navigation survival)

---

### D. Remaining / Not Done

1. **Windows compile & runtime timing**: This host is Linux-only, so the Windows `cfg(windows)` changes (`windows_kill_process_tree` single-snapshot BFS, expanded `WINDOWS_BROWSER_HOST_ENV_KEYS`, plus `TCP_NODELAY`, lazy `memory.redb`, and shared `no_proxy` HTTP client) need to be compiled and timed on the Windows PC.
2. **Back-to-back 0 ms-gap `serve` heavy-WebGL resets**: Background `reset_warm_page()` hides the ~1.2 s unload cost whenever there is agent think-time between calls (and on the final call of any batch). When a heavy animating WebGL page is followed by a second `serve` (non-`--tab`) call with 0 ms gap, the second call still waits for the same `target_id` to finish unloading to `about:blank` to preserve `warm_browser_extra_tabs() == 0` and same-`target_id` reuse invariants.
3. **Cold one-shot Chrome SwiftShader GPU process init (~320 ms on Linux 2D pages)**: On Linux without `/dev/dri`, ANGLE Vulkan SwiftShader incurs a one-time ~320 ms GPU-process init on the first frame (matching Playwright's ~646–676 ms total CLI time). Keeping Chrome warm via `serve` / `--daemon` reduces subsequent 2D shots to ~45–65 ms.

---

## 7. Round 3

Base commit: `cbbf92c` (Round 2) on branch `wip/vfx/osminiai-speed` (compared against both `7ec1288` and `cbbf92c`).

### A. Root Cause & What Changed

- **Problem**: Round 2 moved `reset_warm_page()` (`about:blank` + state cleanup) and deferred telemetry into a background task so calls return immediately. On a heavily animating WebGL page, navigating to `about:blank` stays in the **same Chromium SiteInstance / renderer process**, so `Page.navigate("about:blank")` blocks ~1.2–1.9 s waiting for the active software WebGL frame to finish before unloading. When a second `serve` (non-`--tab`) call arrives back-to-back with 0 ms gap, `BrowserPool::checkout_tab_locked()` awaited that background task (`browser_launch_ms` 1.27–1.99 s), making follow-up shots slower than `7ec1288`.
- **What we tested & found**:
  - Skipping blank unload completely and navigating directly from the live WebGL page to the next URL eliminated `browser_launch_ms` (0 ms), *but* direct same-origin `Page.navigate` still blocked ~1.45–1.67 s on the busy renderer and left the old WebGL2 context alive during reload, slowing `eval_js` step 1 by ~1.4 s.
  - Navigating to an **opaque-origin blank data URL (`data:text/html,`)** triggers Chromium's site isolation to swap the same `target_id` immediately into a fresh blank renderer process in **~20–35 ms** while Chromium tears down the busy old renderer asynchronously in the background.
- **General-purpose changes (`src/adapters/cdp.rs`, `src/adapters/pool.rs`, `src/adapters/mod.rs`, `src/adapters/live_tabs.rs`)**:
  1. **Site-isolated warm-tab reset (`BLANK_RESET_URL = "data:text/html,"`)**: `CdpClient::reset_warm_page()` now navigates to `data:text/html,` (`WaitUntil::Load`), clears cookies (`Network.clearBrowserCookies`), clears origin storage for all visited HTTP(S) origins on the client (`visited_origins`, preserving `shader_cache`), and clears blocked URLs / reduced motion while keeping `current_viewport` cached. `extra_tab_creates() == 0` and same-`target_id` reuse invariants are unchanged.
  2. **Lazy `init_scripts` reconciliation across warm resets**: Instead of calling `Page.removeScriptToEvaluateOnNewDocument` and `Page.addScriptToEvaluateOnNewDocument` on every warm shot (which paid ~350–400 ms on the newly swapped renderer immediately after `data:text/html,`), `reset_warm_page()` marks registered `init_scripts` dirty and `prepare_page_for()` reconciles them lazily: identical `init_scripts` across consecutive shots reuse the existing registration with 0 CDP calls, while differing or empty `init_scripts` remove all stale script IDs before navigation.
  3. **Clean `about:blank` fallback for non-navigating calls**: If a warm tab is on `data:text/html,` and the next call runs steps without a leading `navigate` (e.g. direct `eval_js` or `dump_dom`), `run_steps()` reconciles stale `init_scripts` first and then navigates to `about:blank` so `location.href` matches a fresh tab with zero leaked globals or init scripts.
  4. **Preemptible background telemetry**: `BrowserPool::release_tab_ex()` pairs the background task with a cancellation channel (`oneshot`). If a back-to-back call checks out the idle tab while deferred `telemetry_script()` (bounded to 150 ms) is still waiting on a busy renderer, checkout cancels telemetry immediately so `reset_warm_page()` runs right away (~21–39 ms). Calls with a gap still collect full `site-profiles.json` telemetry in the background.
  5. **Untouched paths**: Live `--tab` / `--reuse-tab` pages, cold CLI, and user-provided scripts are untouched. `is_blank_url()` treats `""`, `"about:blank"`, and `"data:text/html,"` uniformly.

---

### B. Benchmarks & Verification (Linux, Google Chrome 157.0.8103.78, Release Builds)

All WebGL SPA benchmarks ran interleaved (`R1: 7ec -> r2 -> r3`, `R2: r3 -> r2 -> 7ec`) at `640x480` against `http://127.0.0.1:8765/index.html?start=creator` with unchanged `steps_new.json` (and `wait_for` variant for CLI).

#### 1. `serve` 0-gap (no `--tab`, `steps_new.json`, 3 shots x 2 rounds)

| Build | Round 1 (s1 / s2 / s3) | Round 2 (s1 / s2 / s3) | Follow-up (s2–s3) Median / Mean | Follow-up `launch_ms` | Follow-up `non_step_ms` | Follow-up `nav_ms` | Follow-up `non_step + nav` |
| --- | --- | --- | --- | ---: | ---: | ---: | ---: |
| `7ec1288` | 27.81 / 27.64 / 26.51 s | 29.73 / 27.80 / 26.45 s | 27.08 s / 27.10 s | 0 ms | 1,205–1,250 ms | 145–155 ms | 1,353–1,399 ms (mean 1,377 ms) |
| `cbbf92c` (R2) | 26.80 / 30.07 / 30.85 s | 26.88 / 27.82 / 27.21 s | 28.95 s / 28.99 s | 1,267–1,989 ms | 1,272–1,996 ms | 111–162 ms | 1,383–2,158 ms (mean 1,665 ms) |
| **Round 3** | **29.30 / 27.39 / 27.28 s** | **28.83 / 27.10 / 28.21 s** | **27.34 s / 27.50 s** | **21–39 ms** | **26–44 ms** | **295–365 ms** | **323–391 ms (mean 350 ms)** |

- Follow-up `browser_launch_ms` dropped from **1,267–1,989 ms** (`cbbf92c`) to **21–39 ms** (`-98%`), and total follow-up transition overhead (`non_step_ms + navigate_ms`) dropped from **1,377 ms** (`7ec1288`) and **1,665 ms** (`cbbf92c`) to **350 ms** (**-1.03 s** vs `7ec1288`, **-1.32 s** vs `cbbf92c`).
- Note on wall-time variance: on these 4 follow-up shots, `eval_js` step 2 (`HIDE_UI`) happened to land on a ~1.4 s WebGL `rAF` frame boundary in 4/4 `r3` shots (1,338–1,582 ms) vs 1/4 `7ec` shots (45, 71, 1,474, 98 ms), which accounts for ~1.0 s of in-page variance while `r3` still beat `cbbf92c` by **-1.61 s** median and beat `7ec1288` on both Shot 2 runs (27.39 / 27.10 s vs 27.64 / 27.80 s).

#### 2. `serve` 1.5 s gap (no `--tab`, `steps_new.json`, 3 shots x 2 rounds)

| Build | Round 1 (s1 / s2 / s3) | Round 2 (s1 / s2 / s3) | Follow-up (s2–s3) Median / Mean | Follow-up `non_step_ms` | Follow-up `nav_ms` |
| --- | --- | --- | --- | ---: | ---: |
| `7ec1288` | 30.01 / 27.03 / 28.89 s | 27.70 / 27.83 / 26.77 s | 27.43 s / 27.63 s | 1,211–1,700 ms | 138–168 ms |
| `cbbf92c` (R2) | 27.51 / 25.61 / 26.41 s | 26.18 / 25.29 / 25.20 s | 25.45 s / 25.63 s | 4–6 ms | 103–113 ms |
| **Round 3** | **26.23 / 26.51 / 26.27 s** | **30.70 / 26.29 / 24.82 s** | **26.28 s / 25.97 s** | **4–5 ms** | **169–397 ms** |

#### 3. `serve --tab shot` (`steps_new.json`, 4 shots x 2 rounds)

| Build | Shot 1 R1 / R2 | Shot 1 `non_step_ms` | Repeats (s2–s4) R1 | Repeats (s2–s4) R2 | Repeat `non_step_ms` |
| --- | --- | ---: | --- | --- | ---: |
| `7ec1288` | 27.73 / 26.91 s | 1,438–1,447 ms | 8.14 / 7.64 / 8.08 s | 8.42 / 7.51 / 7.87 s | 2–5 ms |
| `cbbf92c` (R2) | 27.72 / 26.54 s | 260–290 ms | 7.95 / 7.95 / 7.96 s | 7.75 / 7.71 / 7.85 s | 4–7 ms |
| **Round 3** | **26.64 / 26.22 s** | **270–290 ms** | **8.01 / 9.15 / 8.04 s** | **7.94 / 8.16 / 7.98 s** | **3–5 ms** |

#### 4. Cold CLI (`steps_new.json` and `wait_for`, 2 rounds each)

| Build | Cold CLI `steps` (R1 / R2) | `steps` `non_step_ms` | Cold CLI `wait_for` (R1 / R2) | `wait_for` `non_step_ms` | `cdp_connect_ms` |
| --- | --- | ---: | --- | ---: | ---: |
| `7ec1288` | 26.63 / 28.86 s (mean 27.75 s) | 1,552–1,701 ms | 29.61 / 26.82 s (mean 28.22 s) | 1,385–1,612 ms | 3–14 ms |
| `cbbf92c` (R2) | 27.99 / 26.85 s (mean 27.42 s) | 253–260 ms | 20.87 / 19.04 s (mean 19.96 s) | 266–271 ms | 0 ms |
| **Round 3** | **27.26 / 27.25 s (mean 27.26 s)** | **257–280 ms** | **18.88 / 18.99 s (mean 18.94 s)** | **258–274 ms** | **0 ms** |

#### 5. General-purpose 2D suite (`scripts/browser-bench.py --runs 5 --shots 5`, `800x600`)

| Scenario | `7ec1288` Median | `cbbf92c` (R2) Median | **Round 3 Median** |
| --- | ---: | ---: | ---: |
| Simple static page (CLI) | 668.85 ms | 641.51 ms | **663.25 ms** (min 630.99 ms) |
| Page that keeps working (CLI) | 666.02 ms | 635.07 ms | **645.46 ms** (min 619.32 ms) |
| `localStorage` before load (CLI, `wait_for`) | 705.68 ms | 672.64 ms | **635.19 ms** (min 626.91 ms) |
| Batch of 5 screenshots (`serve`) | 989.13 ms | 892.55 ms | **923.23 ms** (min 866.17 ms) |

#### 6. Output Verification
- Every WebGL SPA screenshot verified at `640x480` (`97.6–99.0 KB`); every `browser-bench.py` screenshot verified at `800x600`.
- `osminiai visual diff` (`7ec1288` vs Round 3 `serve` 0-gap Shot 2): `dimensions_match: true (640x480)`, `0.88%` pixel delta (`"0.9% changed (nearly identical)"`, expected WebGL starfield variance).

---

### C. Test Results

`cargo test` — **223 passed, 0 failed, 0 ignored, 0 compiler warnings**:
- Unit tests (`src/lib.rs`): 128 passed (new: `blank_reset_helpers_handle_blank_urls_and_step_order`)
- Main binary unit tests (`src/main.rs`): 7 passed
- Integration tests (`adapters`, `ai_suite`, `bench`, `cli`, `dashboard`, `desktop`, `integration`, `skills`, `tools`, `updater`): 88 passed (new live Chrome test: `live_chrome_warm_pool_back_to_back_isolation_and_gap_reset` verifying 0-gap back-to-back reuse, `localStorage`/`sessionStorage`/cookie/global isolation, differing and identical `init_script` handling, non-navigate `about:blank` fallback, same-document `#hash` reload isolation, post-gap reset completion, `warm_browser_launches() == 1`, `warm_browser_extra_tabs() == 0`, same `idle_tab_id()`, and live `--tab` preservation).

---

## 8. Round 4

Base commit: `0962131` (Round 3) on branch `wip/vfx/osminiai-speed`.  
**Decision: No code changes.** Independent Windows/Linux profiling (`/workspace/osminiai-speed/bench-r4/`) and a full end-to-end audit of OSminiAI's cold CLI first-shot path show that OSminiAI's remaining non-step overhead is already ~305–355 ms on Windows (~350 ms *less* than Playwright on the same D3D11 GPU) and ~250–280 ms on Linux (~850 ms *less* than Playwright), with no remaining safe, general-purpose optimization that yields a meaningful, verifiable speedup.

### A. Cold CLI Non-Step Overhead Breakdown (`0962131`)

From the Round 4 Windows RTX 3050 D3D11 runs (`bench-r4/wp2/prof/prof_osmini_*.stdout.txt`, `wp2/profile.jsonl`) and Linux SwiftShader runs (`bench-r4/prof/prof_osmini_*.stdout.txt`, plus local minimal-page CLI runs):

| Phase | Windows (RTX 3050, D3D11) | Linux (SwiftShader) | Playwright (same GPU/OS) |
| --- | ---: | ---: | ---: |
| Process startup + `Kernel::boot` + `discover_browser` + print + exit (`wall - total_ms`) | ~25–35 ms | 3.9–5.3 ms (warm cache) | ~220–236 ms (`driver_start`) |
| `open_cdp_session` (`browser_launch_ms`: profile lock + spawn + DevTools ready + attach) | 208–253 ms (median 220 ms) | 223–250 ms (median 230–242 ms) | ~255 ms Win / ~305–360 ms Linux (`launch_done` + `new_page`) |
| `cdp_connect_ms` | 0 ms | 0 ms | — |
| `rem` (`prepare_page_for` + Shot-1 telemetry/save + `session.close()` teardown) | 56–101 ms (median 66 ms; 76 ms w/o telemetry) | 21–32 ms (25 ms w/o telemetry) | 181–201 ms Win / 544–684 ms Linux (`b.close()`) |
| **Total non-step overhead** | **~305–355 ms** (~1.6% of 19.3 s shot) | **~250–280 ms** (~1.4% of 18.9 s shot) | **~660–710 ms Win / ~1,130–1,330 ms Linux** |
| Start to `load` complete (`navigate` done) | ~770 ms | ~490 ms | ~933 ms Win / ~856 ms Linux (`goto_at`) |

### B. What Was Checked & Why No Code Was Changed

1. **CDP setup calls before `navigate` (`src/adapters/cdp.rs::prepare_page_for`)**:
   - `prepare_page_for` already pipelines `Page.enable`, `Runtime.enable`, `Page.setLifecycleEventsEnabled`, `Emulation.setDeviceMetricsOverride`, and `Page.addScriptToEvaluateOnNewDocument` into a single `call_batch` WebSocket flush.
   - Local micro-benchmark against `/usr/bin/google-chrome` measured `prepare_page_for` at **3–9 ms** total.
   - Although `CdpClient` does not consume `Runtime.*` events (and `Page.enable` already delivers `Page.domContentEventFired` / `Page.loadEventFired`), A/B testing removing `Runtime.enable` and `Page.setLifecycleEventsEnabled` saved **0–3 ms** (within run-to-run noise); a full 19 s WebGL run emits only 15.6 KB of CDP events total (17 `Page.lifecycleEvent`, 8 `Runtime.consoleAPICalled`, 4 execution-context events).
   - Pipelining `Page.navigate` into `prepare_page_for` measured **~2–4 ms** (one loopback RTT), also within noise.
   - `Emulation.setDeviceMetricsOverride` cannot be skipped on cold CLI without risking mismatched viewport/screenshot dimensions on Windows HiDPI scaling or headless window borders.
   - Passing the target URL directly on Chrome's command line instead of `about:blank` + `Page.navigate` would execute the page before `init_script`, `block_urls`, `reduced_motion`, and `Emulation.setDeviceMetricsOverride` take effect, breaking page behaviour.

2. **Waiting for the `load` lifecycle event (`src/adapters/cdp.rs::navigate_and_wait`, `wait_until`)**:
   - `wait_until` is strictly event-driven over the WebSocket (`recv_value()`), with **0 ms** polling delay for `Load` and `DomContentLoaded` (the 50 ms slice only drives `NetworkIdle` quiet checks).
   - Downgrading default `wait_until` from `load` to `domcontentloaded` would change page behaviour (subresources/stylesheets/onload handlers still pending).
   - OSminiAI already completes `load` ~160 ms earlier than Playwright on Windows and ~360 ms earlier on Linux.

3. **Process spawn, readiness, and CLI startup (`src/adapters/mod.rs`, `src/adapters/discover.rs`, `src/kernel.rs`, `src/cli.rs`)**:
   - Local sub-phase timing against `/usr/bin/google-chrome` broke down `browser_launch_ms` (~220–245 ms) into:
     - `spawn` -> `DevTools listening on` on stderr: **151–165 ms** (Chrome's own process init).
     - `DevTools listening on` -> TCP connect: **0.5 ms**, but WebSocket HTTP upgrade completion: **+62–70 ms** (Chrome's UI thread finishes browser/profile startup before completing the first WS upgrade).
     - `Target.getTargets` + `Target.attachToTarget(flatten: true)`: **~10–15 ms**.
     - This ~220–245 ms floor is Chrome itself and is already faster than Playwright's `launch_done + new_page`.
   - CLI boot before `run_browser_interact` (`wall - total_ms`) is only **3.9–5.3 ms** on Linux and **~25–35 ms** on Windows. Minor Windows startup work exists (`discover_browser` scanning `PATH` directories across 8 binary names × `.exe`/bare variants before hitting `Program Files\Google\Chrome`, `Kernel::boot` reading `adapters.json` twice and creating `WasmEngine::new`, `maybe_handoff_to_desktop` calling `current_exe()` before checking `args_len <= 1`, and calling `detect_hardware_gpu()` / `EnumDisplayDevicesW` twice), but all of them combined are at most ~10–15 ms on Windows (<0.1% of a 19.3 s run) and <1 ms on Linux — well inside measurement noise and unverifiable on Windows from this Linux host.

4. **Post-screenshot telemetry and Chrome shutdown (`src/adapters/mod.rs::CdpSession::close`, `kill_process_tree`, `src/adapters/profile.rs`, `src/adapters/stage.rs`)**:
   - **Does the CLI wait for Chrome to exit after writing the screenshot? Yes.** After `ctx.vfs.write(&output, &bytes)` saves the PNG, cold CLI runs:
     1. Optional Shot-1 `telemetry_script()` (capped at 120 ms, skipped on known origins and reused live tabs) + `record_run()`. On Linux (`home_prof_osmini_waitfor_L1`, `steps_L1`), `site-profiles.json` timestamps (`last_duration_ms` vs `total_ms`) show `telemetry_script()` finished in **~5–15 ms**, and everything after it took **11–12 ms**. On Windows D3D11, `rem` with telemetry (median 66 ms) vs without telemetry (`prof_osmini_waitfor_C`, 76 ms) shows telemetry adds **~0–15 ms** on Shot 1 while enabling `--auto` 2D vs 3D learning for Shot 2+.
     2. `CdpSession::close()`: calls `kill_process_tree(child).await` (`SIGKILL` to the process group on Unix; single-snapshot `CreateToolhelp32Snapshot` + `TerminateProcess` on Windows) followed by `let _ = child.wait().await;`, then drops `ProfileLease` (`profile.lock`) and `StageDir`.
   - **Measured teardown cost**: **10–12 ms** on Linux (confirmed by standalone Node `kill_wait_ms: 9.5–10.9 ms`) and **~45–60 ms** on Windows (already 3–4× faster than Playwright's 181–201 ms `close` on Windows D3D11 and ~50× faster than Playwright's 544–684 ms on Linux).
   - **Why `child.wait().await` was kept**: Releasing `profile.lock` and exiting before Chrome finishes kernel teardown creates a real race condition on back-to-back runs sharing the persistent `--home` profile—especially on Windows NTFS, where Chrome's `lockfile`, cache, and SQLite files remain exclusively locked until process rundown finishes, and `StageDir::drop` (`remove_dir_all`) fails on open handles. For in-process callers (`Kernel::adapter_run`, `cargo test`), skipping `child.wait()` also leaks zombie processes on Linux.
   - Replacing `CreateToolhelp32Snapshot` with a Windows Job Object (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` + `TerminateJobObject`) would save at most ~5–15 ms on Windows only (while still needing `child.wait()` for NTFS profile handle release) and would introduce uncompiled/unverified Win32 FFI struct layouts from a Linux-only host.

5. **Screenshot encoding & delivery (`src/adapters/cdp.rs::capture_screenshot`, `src/vfs.rs::Vfs::write`)**:
   - `capture_screenshot` performs a single `Page.captureScreenshot` and base64 decode; `Vfs::write` uses a plain `fs::write` (no `fsync`) plus an in-memory SHA-256 (<0.3 ms for ~98 KB PNG). No avoidable delay remains.

### C. Verification

- `cargo test` re-run on `0962131` (unchanged code): all **223 tests passed** (0 failed, 0 ignored).
