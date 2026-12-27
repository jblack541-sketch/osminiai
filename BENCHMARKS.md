# OSminiAI benchmarks

These numbers come from one official run of the release binary:

```bash
cargo build --release
./target/release/osminiai bench
./target/release/osminiai bench --json
```

Reproduce on another machine with the same commands. Docker, Git, Python, and Chrome rows are measured when those tools exist and marked `N/A` when they do not.

## Host

| Item | Value |
| --- | --- |
| OS | Ubuntu 24.04.5 LTS, Linux 6.12.120+ x86_64 |
| CPU | Intel(R) Xeon(R) Processor, 4 cores |
| RAM | 16003 MiB |
| Hostname | cursor |
| Binary | `./target/release/osminiai` (release, LTO) |
| Git | git version 2.43.0 |
| Python | Python 3.12.3 |
| Chrome | Google Chrome 157.0.8103.50 |
| Docker | Docker version 29.1.3, build 29.1.3-0ubuntu3~24.04.2 (`sudo docker`) |

## Headline results

- Warm isolated session create: **106 µs median**, **3.67x** faster than `sh -c true` (**72.8%** time saved).
- Cold `osminiai` CLI start: **1.81 ms median**, **0.22x** vs `sh -c true` (CLI process spawn is slower than a bare shell).
- Docker `alpine true`: **193.62 ms median**, **232.65 ms p95**. Cold CLI start is **107.03x** faster (**99.1%** time saved). The image was pre-pulled; the timed command is `sudo docker run --rm alpine true`.
- 50-file snapshot+rollback, every file rewritten: **4.83 ms**, **3.77x** / **73.4%** faster than Git; **1.04x** / **4.1%** faster than directory copy.
- 200-file snapshot+rollback, every file rewritten: **21.15 ms**, **2.25x** / **55.6%** faster than Git; **1.06x** / **6.0%** faster than directory copy.
- 50-file snapshot+rollback, 5 files changed: **981 µs**, **3.48x** / **71.3%** faster than directory copy and **14.25x** / **93.0%** faster than Git.
- 200-file snapshot+rollback, 5 files changed: **3.09 ms**, **4.21x** / **76.3%** faster than directory copy and **9.09x** / **89.0%** faster than Git.
- Wasm Fibonacci(28) warm cached call: **13 µs**. Native `python3` subprocess: **9.58 ms**. That subprocess median is almost entirely interpreter startup (`python3 -c pass` = **9.59 ms**).
- 50 concurrent agent sessions: **11.19 ms** wall clock, **4468 sessions/s**, **22.49 MiB** RSS.
- Headless Chrome dump-dom: **475.98 ms** median. Screenshot: **627.99 ms** median.

When every file changes, rollback still has to restore every file, so the all-files rows stay close to a full directory copy. The 5-changed rows are the copy-on-write case: snapshots stay metadata-only and rollback rewrites only the dirty paths.

## Exact `osminiai bench` output

```text
# OSminiAI benchmark report

- Generated unix ms: `1797936518323`
- Binary: `./target/release/osminiai`
- Quick mode: `false`
- Host: linux x86_64 | Intel(R) Xeon(R) Processor | 4 cores | 16003 MiB RAM | Linux 6.12.120+
- Tools: docker=Docker version 29.1.3, build 29.1.3-0ubuntu3~24.04.2, git=git version 2.43.0, python=Python 3.12.3, chrome=Google Chrome 157.0.8103.50

## Head-to-head comparison

| Benchmark | Candidate median | Baseline median | Candidate p95 | Baseline p95 | Speedup | % faster | % time saved |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Isolated session startup (warm in-process) | 106 µs | 389 µs | 124 µs | 468 µs | 3.67x | 72.8% | 72.8% |
| Isolated session startup (cold CLI process) | 1.81 ms | 389 µs | 1.90 ms | 468 µs | 0.22x | -365.0% | -365.0% |
| Isolated session startup vs Docker | 1.81 ms | 193.62 ms | 1.90 ms | 232.65 ms | 107.03x | 99.1% | 99.1% |
| Workspace snapshot+rollback (50 files) vs directory copy | 4.83 ms | 5.03 ms | 6.78 ms | 5.35 ms | 1.04x | 4.1% | 4.1% |
| Workspace snapshot+rollback (50 files) vs git | 4.83 ms | 18.18 ms | 6.78 ms | 22.54 ms | 3.77x | 73.4% | 73.4% |
| Workspace snapshot+rollback (50 files, 5 changed) vs directory copy | 981 µs | 3.41 ms | 1.04 ms | 3.63 ms | 3.48x | 71.3% | 71.3% |
| Workspace snapshot+rollback (50 files, 5 changed) vs git | 981 µs | 13.98 ms | 1.04 ms | 14.97 ms | 14.25x | 93.0% | 93.0% |
| Workspace snapshot+rollback (200 files) vs directory copy | 21.15 ms | 22.50 ms | 22.35 ms | 25.41 ms | 1.06x | 6.0% | 6.0% |
| Workspace snapshot+rollback (200 files) vs git | 21.15 ms | 47.69 ms | 22.35 ms | 53.16 ms | 2.25x | 55.6% | 55.6% |
| Workspace snapshot+rollback (200 files, 5 changed) vs directory copy | 3.09 ms | 13.03 ms | 3.31 ms | 16.46 ms | 4.21x | 76.3% | 76.3% |
| Workspace snapshot+rollback (200 files, 5 changed) vs git | 3.09 ms | 28.12 ms | 3.31 ms | 30.31 ms | 9.09x | 89.0% | 89.0% |
| Sandboxed compute cold compile vs native script | 38 µs | 9.58 ms | 50 µs | 10.66 ms | 252.16x | 99.6% | 99.6% |
| Sandboxed compute warm cached vs native script | 13 µs | 9.58 ms | 15 µs | 10.66 ms | 737.08x | 99.9% | 99.9% |

## Raw measurements

| Measurement | Samples | Median | p95 | Min | Max | Notes |
| --- | ---: | ---: | ---: | ---: | ---: | --- |
| osminiai_session_create_warm | 21 | 106 µs | 124 µs | 89 µs | 136 µs |  |
| osminiai_cli_cold_start | 21 | 1.81 ms | 1.90 ms | 1.69 ms | 3.52 ms |  |
| native_shell_spawn | 21 | 389 µs | 468 µs | 362 µs | 471 µs |  |
| docker_alpine_true | 21 | 193.62 ms | 232.65 ms | 163.62 ms | 243.05 ms | runtime=sudo docker |
| osminiai_vfs_snapshot_rollback_50 | 15 | 4.83 ms | 6.78 ms | 4.77 ms | 6.78 ms |  |
| native_dir_copy_restore_50 | 15 | 5.03 ms | 5.35 ms | 4.93 ms | 5.35 ms |  |
| git_commit_reset_50 | 15 | 18.18 ms | 22.54 ms | 17.16 ms | 22.54 ms |  |
| osminiai_vfs_snapshot_rollback_50_sparse | 15 | 981 µs | 1.04 ms | 958 µs | 1.04 ms |  |
| native_dir_copy_restore_50_sparse | 15 | 3.41 ms | 3.63 ms | 3.31 ms | 3.63 ms |  |
| git_commit_reset_50_sparse | 15 | 13.98 ms | 14.97 ms | 13.11 ms | 14.97 ms |  |
| osminiai_vfs_snapshot_rollback_200 | 15 | 21.15 ms | 22.35 ms | 19.94 ms | 22.35 ms |  |
| native_dir_copy_restore_200 | 15 | 22.50 ms | 25.41 ms | 20.30 ms | 25.41 ms |  |
| git_commit_reset_200 | 15 | 47.69 ms | 53.16 ms | 41.91 ms | 53.16 ms |  |
| osminiai_vfs_snapshot_rollback_200_sparse | 15 | 3.09 ms | 3.31 ms | 2.96 ms | 3.31 ms |  |
| native_dir_copy_restore_200_sparse | 15 | 13.03 ms | 16.46 ms | 12.67 ms | 16.46 ms |  |
| git_commit_reset_200_sparse | 15 | 28.12 ms | 30.31 ms | 14.64 ms | 30.31 ms |  |
| osminiai_wasm_fib_cold | 21 | 38 µs | 50 µs | 36 µs | 74 µs |  |
| osminiai_wasm_fib_warm | 21 | 13 µs | 15 µs | 12 µs | 19 µs |  |
| native_script_fib | 21 | 9.58 ms | 10.66 ms | 9.37 ms | 10.96 ms | interpreter=python3 |
| native_script_startup | 21 | 9.59 ms | 10.90 ms | 9.37 ms | 14.82 ms | interpreter=python3 |
| headless_browser_dump_dom | 5 | 475.98 ms | 523.93 ms | 467.28 ms | 523.93 ms |  |
| headless_browser_screenshot | 5 | 627.99 ms | 633.78 ms | 622.39 ms | 633.78 ms |  |

## Multi-agent density

| Sessions | Wall clock | Throughput | RSS | Peak RSS |
| ---: | ---: | ---: | ---: | ---: |
| 20 | 5.33 ms | 3752.49 sessions/s | 20.63 MiB | 20.63 MiB |
| 50 | 11.19 ms | 4468.37 sessions/s | 22.49 MiB | 22.49 MiB |

Speedup = baseline median / candidate median. % faster and % time saved = (baseline − candidate) / baseline × 100. Negative values mean the candidate took longer than the baseline.

## Methodology notes

- Warm session startup creates an isolated OSminiAI session inside an already-booted kernel. Cold CLI startup includes process spawn, kernel boot, and the first VFS write.
- Native shell baseline is `sh -c true` on Unix and `cmd /C exit 0` on Windows.
- Snapshot comparisons time snapshot/backup + modify + rollback/restore on the same mixed-size corpus. The all-files rows rewrite every file. The 5-changed rows rewrite five files so diff-based rollback can skip the rest. Directory copy and Git still restore the whole tree.
- Wasm compute is in-process. The native script baseline is a fresh `python3`/`python`/`sh` subprocess running the same iterative Fibonacci(28), so it includes interpreter startup.
- Snapshot engine uses content-addressed blobs, metadata-only manifests, and diff-based rollback that rewrites only changed, added, or deleted files.
- Docker/Podman baseline pre-pulls `alpine` and then times `run --rm alpine true`. The row is N/A when no container runtime can start.
- Chrome rows are N/A when those tools are missing. Browser timings are end-to-end adapter latency on a local VFS HTML+JS page.
```

## How to read the compute comparison

The Wasm vs `python3` speedup measures sandbox call latency against spawning a host interpreter. `python3 -c pass` already costs 9.59 ms median on this host, and Fibonacci(28) inside that process adds essentially nothing beyond that startup. OSminiAI Wasm stays in-process, so the table compares an in-kernel sandbox call with a fresh interpreter subprocess.

## Workload details

- Snapshot corpus: mixed sizes (about 0.5–1.3 KiB files, 16 KiB files, and 128 KiB files).
- All-files snapshot rows rewrite every file between snapshot and rollback.
- 5-changed snapshot rows rewrite the first five files and leave the rest untouched.
- Git baseline: `git add -A && git commit --allow-empty`, then modify, then `git reset --hard HEAD && git clean -fd`.
- Directory-copy baseline: full tree copy, modify, delete, restore from the copy.
- Docker baseline: `sudo docker pull alpine` before timing, then `sudo docker run --rm alpine true`. Ubuntu's `ubuntu` user cannot talk to the daemon without sudo.
- Density sessions each create a workspace, write 5 files, snapshot, run Wasm Fibonacci(28), write shared memory, mutate a file, and roll back.
- Browser pages are local VFS HTML with an inline script that mutates the DOM.

## Browser comparison against Playwright

These numbers come from one official run of the release binary on this Linux host, using the same Chrome install for both drivers:

```bash
cargo build --release
python3 -m pip install playwright
python3 scripts/browser-bench.py --runs 5
python3 scripts/browser-bench.py --runs 5 --json
```

The suite serves four local pages from `benchmarks/pages/`:

1. a simple static page
2. a busy page that keeps animating, polling, and holding an event stream open after `load`
3. a page that reads `localStorage` during startup, with the value set by `init_script`
4. a batch of 5 screenshots in one warm `osminiai serve` session

Every timed screenshot is checked to be exactly 800×600 pixels. Playwright was installed for this run. Puppeteer was not installed, so that driver is `N/A`. Windows was not measured on this host.

| Scenario | OSminiAI median | OSminiAI min–max | Playwright median | Playwright min–max | PNG |
| --- | ---: | ---: | ---: | ---: | --- |
| Simple static page | 456.25 ms | 417.55–471.42 ms | 615.95 ms | 596.99–659.99 ms | 800×600 |
| Page that keeps working after load | 431.88 ms | 411.54–469.52 ms | 636.33 ms | 618.25–664.37 ms | 800×600 |
| `localStorage` set before load | 422.04 ms | 397.34–446.18 ms | 630.32 ms | 611.76–643.36 ms | 800×600 |
| Batch of 5 screenshots | 823.45 ms | 819.82–860.06 ms | 824.09 ms | 749.60–829.00 ms | 800×600 |

On this host, OSminiAI was faster than Playwright on the static, busy, and storage pages. The 5-screenshot batch medians were 823.45 ms for OSminiAI `serve` and 824.09 ms for Playwright. Reproduce with the commands above; another machine will report its own times.

### Font-cache environment

Headless Chrome on Linux rebuilds its fontconfig cache when the process cannot see the host cache. That rebuild is expensive on machines with many installed fonts, and it shows up in cold-start browser timings.

OSminiAI still isolates each Chrome profile: `HOME`, `TMPDIR`/`TEMP`, and `--user-data-dir` stay inside a fresh temporary profile. On Linux/Unix the Chrome child also receives the host `XDG_CACHE_HOME` (or `<real HOME>/.cache` when that directory exists) plus any host `FONTCONFIG_PATH`, `FONTCONFIG_FILE`, and `FONTCONFIG_CACHE`. Chrome can then read the existing fontconfig cache instead of rebuilding it on every cold start. Temporary profile cleanup deletes only OSminiAI's isolated profile directory and never deletes or rewrites the host cache.

The tables above are the previously recorded official run on this host. They were not re-measured for this note. Reproduce with the commands above; another machine will report its own times. If a machine has no host font cache yet, or `HOME/.cache` is missing, Chrome still builds the cache on first launch. A container without fonts, or a Windows host, will also report its own times.

## Mini voice reference check

The ignored `promo_wav` test uses Kokoro v1.0 int8, ONNX Runtime 1.32.0,
the bundled style, British English and speed 1.0. The test line was
“Gamemaker says: the new build is ready. Click me to pick a bot and chat.”

On Linux x86-64 the Rust WAV lasted 3.989 s, compared with 4.011 s for
`raw_int8.wav` from kokoro-onnx 0.6.1 (0.53% shorter). The Pearson
correlation of the two log spectra was 0.9957. For each mono 24 kHz WAV,
use 1024-sample Hann windows with a 256-sample hop, average the real FFT
magnitudes across frames, then take the log after adding 1e-7. This measures
overall spectral similarity and does not evaluate individual pronunciations.

| Input | loqui-g2p 0.4.0 British | eSpeak en-gb reference |
| --- | --- | --- |
| Test line | ɡˈAmmˌAkə sˈɛz: ðə njˈuː bˈɪld ɪz ɹˈɛdi. klˈɪk mˌiː tə pˈɪk ɐ bˈɒt and ʧˈat. | ɡˈeɪmmeɪkə sˈɛz: ðə njˈuː bˈɪld ɪz ɹˈɛdi. klˈɪk mˌiː tə pˈɪk ɐ bˈɒt and tʃˈat. |
| Gamemaker | ɡˈAmmˌAkə | ɡˈeɪmmeɪkə |
| VFX & 3D | vˌiːˌɛfˈɛks and θɹˈiː dˈiː | vˌiːˌɛfˈɛks and θɹˈiː dˈiː |
| OSminiAI | ˌɒsmɪnˈI | ˈəʊ smˈɪni ˌeɪˈaɪ |

The speech input expands OSminiAI to “OS mini AI” (ˌQˈɛs mˈɪni ˈAˌI).
Loqui uses Kokoro symbols such as A for eɪ and ʧ for tʃ.
