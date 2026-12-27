# Easy Install, Connect, Guide, and Auto-Update Notes (VD-110)

## Summary of Implementation

### 1. One-Line Install Scripts (`scripts/install.sh`, `scripts/install.ps1`, `scripts/test-install.sh`)
- **`scripts/install.sh`** (Linux x86_64, POSIX `sh`):
  - Wrapped in `main "$@"` with no reliance on `$0` being a file so `curl -fsSL https://osminiai.org/install.sh | sh` and `... | sh -s -- --version X` work cleanly.
  - Supports `--version X.Y.Z` (and `--version=X.Y.Z`), `--prefix DIR` (and `--prefix=DIR`), `--no-modify-path`, `--uninstall`, `--help`, plus env vars `OSMINIAI_VERSION`, `OSMINIAI_UNINSTALL=1`, `OSMINIAI_NO_PATH=1`, `OSMINIAI_PREFIX`, and `OSMINIAI_DOWNLOAD_BASE`.
  - Validates missing values for `--version` / `--prefix` with clear errors.
  - Verifies SHA256 against `SHA256SUMS.txt`, handling optional leading `*` binary mode markers, `./` prefixes, CRLF line endings, and uppercase/lowercase hex.
  - Installs per-user into `<prefix>/share/osminiai/versions/<ver>/`, points `<prefix>/share/osminiai/current` to it (symlink with copy fallback), keeps current + previous version, writes a marked launcher at `<prefix>/bin/osminiai` (backing up any pre-existing non-managed launcher), and updates `~/.profile` / `~/.bashrc` between `# >>> OSminiAI >>>` / `# <<< OSminiAI <<<` markers.
  - Uninstall uses portable `awk` + `mktemp` + `cp -p` + `mv` (resolving symlinked profiles via `readlink -f` instead of GNU-only `sed -i --follow-symlinks`), removes managed launcher and install dirs/state, and leaves `.osminiai` workspaces untouched.
- **`scripts/install.ps1`** (Windows x64, PowerShell 5.1+ compatible):
  - Uses only PowerShell 5.1+ syntax (no PS7-only operators, 2-arg `Join-Path`, TLS 1.2 enabled, `-UseBasicParsing`, `User-Agent` header on GitHub API calls).
  - Supports `irm https://osminiai.org/install.ps1 | iex` with `param(...)` defaults reading `OSMINIAI_VERSION`, `OSMINIAI_UNINSTALL`, and `OSMINIAI_NO_PATH`.
  - Verifies SHA256 against `SHA256SUMS.txt` including optional leading `*` binary marker and `./` prefix.
  - Installs to `%LOCALAPPDATA%\OSminiAI\versions\<ver>\`, activates `%LOCALAPPDATA%\OSminiAI\current` via directory junction (copy fallback), checks running processes safely before swapping/uninstalling, updates User `Path` preserving `REG_EXPAND_SZ`, and manages the Start Menu shortcut.
  - Uninstall removes the Start Menu shortcut case-insensitively (`OrdinalIgnoreCase` on normalized full paths) when pointing to `current\OSminiAI-Desktop.exe` or inside the OSminiAI install root, cleans up `staged`/`update-state.json`/`update.lock`, and preserves `.osminiai` workspaces.

### 2. Agent Connection (`src/connect.rs`, CLI, Companion API, Desktop UI)
- Commands:
  - `osminiai connect <agent> [--dry-run] [--instructions] [--project] [--binary PATH]`
  - `osminiai connect --list [--json]`
  - `osminiai connect --all [--dry-run] [--instructions]`
  - `osminiai disconnect <agent> [--dry-run] [--instructions]`
  - `osminiai disconnect --all`
- **JSONC minimal text editor**: Parses `//` line comments, `/* ... */` block comments, trailing commas, and UTF-8 BOMs. Inserts, updates, or removes only the `"osminiai"` entry inside the target section (`mcp`, `servers`, `mcpServers`), creating the section if missing, preserving user comments, indentation, line endings, and formatting. Every minimal edit is re-parsed and semantically verified before returning; invalid or ambiguous files return a clear error.
- **CLI data-loss protection & backups**: Always writes a timestamped `.osminiai-backup-<ts>` before modifying any config or instructions file and keeps it. Agent CLIs run with the inherited environment (`HOME`, `XDG_CONFIG_HOME`, `CODEX_HOME`, `CLAUDE_CONFIG_DIR`, `GEMINI_CLI_HOME`, `USERPROFILE`, `APPDATA`, etc.). After a CLI runs, `connect` verifies that other top-level keys, other MCP server entries, and comments were preserved; if the CLI stripped comments or lost data, `connect` falls back to its minimal direct edit on the original content while keeping the backup.
- **Windows `.cmd`/`.bat` shims**: Still detects agents installed via `.cmd`/`.bat` shims on `PATH`, but prefers direct file edits instead of spawning batch shims through `cmd.exe`.
- **Usage instructions block (`--instructions`)**: Writes/updates/removes a concise, versioned "How to use OSminiAI" block between `<!-- osminiai:instructions:start vX.Y.Z -->` and `<!-- osminiai:instructions:end -->` covering workspaces (VFS), undo snapshots, skills, headless browser/Blender/CLI adapters, how to read the full guide (`osminiai://guide`, `osminiai_guide`, `osminiai guide`), and safety guidelines.
- **Companion API & UI (`src/server.rs`, `src/ui.html`)**: Exposes `GET /api/companion/connect`, `POST /api/companion/connect`, and `POST /api/companion/disconnect` backing the Agents panel "Connect to OSminiAI" UI.

### 3. Generated Guide (`src/guide.rs`, `src/mcp_catalog.rs`, `src/mcp.rs`)
- `osminiai guide [--format md|json]` generates CLI commands/arguments from `clap::CommandFactory`, MCP tools from `mcp::tool_catalog()`, and adapters from built-in adapters plus `adapters.json`.
- Filters out repetitive `--help` argument lines from every command for clean markdown output and formats browser, Blender, and custom CLI adapter descriptions readably (no raw JSON arrays/quotes).
- Exposed over MCP via resource `osminiai://guide` and prompt `osminiai_guide`.

### 4. Headless / CLI Auto-Update (`src/auto_update.rs`, `src/updater.rs`)
- Commands: `osminiai update --auto on|off|status`, `osminiai update --rollback`, plus existing `osminiai update [--check]`.
- Auto-update defaults to **off**; when off, startup overhead is minimal (no network, no locks, no writes — at most a single missing-file stat/open).
- **Managed install detection (`Install::locate`)**: Detects `.osminiai-version` under `versions/<v>` or `current` (resolving Linux symlinks and Windows junctions, with case-insensitive directory name matching on Windows and fallback if canonicalization fails).
- **Full bundle staging & extraction (`src/updater.rs`)**: `extract_tar_gz` extracts the entire bundle (`osminiai`, `osminibrowser/`, `skills/`, `vrooom/`, docs, `adapters.json`), preserves executable permission bits, preserves relative symlinks safely (rejecting escaping/absolute symlink targets), and `find_file_named` picks the shallowest binary match.
- **Process safety**: Never swaps mid-command or mid-MCP session. Before applying a staged update on Windows, checks running processes via Win32 ToolHelp (`CreateToolhelp32Snapshot` + `QueryFullProcessImageNameW`) and defers switching (preserving `state.staged`) if another process is running from the install directory (including `OSminiAI-Desktop.exe`, `osminibrowser`, or another MCP session). On Linux, atomic symlink switches are safe while other processes run from `versions/<old>` (which is retained); if `current` fell back to a copied directory, `/proc/*/exe` is checked and switching is deferred while processes run from it.
- **Deterministic rollback**: Records `previous` version in `update-state.json` (with deterministic semver fallback if upgraded via install script without state) rather than relying on filesystem `mtime`. `osminiai update --rollback` works even when auto-update is off.
- **Windows console behavior**: Background worker (`--internal-stage-update`) and `mklink /J` always pass `CREATE_NO_WINDOW` (`0x08000000`). Foreground re-exec checks `GetConsoleWindow()` so interactive consoles are inherited without popping a new window, while GUI/MCP parents with no console pass `CREATE_NO_WINDOW`.

## Verification Performed
- `cargo test` (full test suite: 266 lib unit tests + all integration tests in `tests/`) — **all passed**, zero warnings.
- `cargo build --target x86_64-pc-windows-gnu --bins` — **succeeded**, zero warnings.
- `sh -n scripts/install.sh` and isolated temp-HOME test under `/var/tmp/osminiai-easy-install-home` exercising:
  - `--version` missing-value error handling
  - `SHA256SUMS.txt` with `*` binary marker and CRLF line endings
  - Piped execution (`cat scripts/install.sh | sh -s -- ...` and `sh < scripts/install.sh`)
  - Pre-existing launcher backup, idempotent re-run, and symlink-safe `.bashrc` uninstall
- Isolated temp-HOME CLI smoke test under `/var/tmp/osminiai-easy-install-home` exercising `osminiai guide`, `osminiai connect --list`, `osminiai connect opencode --instructions`, `osminiai disconnect opencode --instructions` (verifying JSONC comments/trailing commas preserved), and `osminiai update --auto status`.

## Incomplete / Not Executed on This Host
- **Live Windows execution**: `scripts/install.ps1` (PS 5.1 runtime, junction creation, registry `Path` editing, Start Menu shortcut removal) and the Windows `auto_update.rs` process-detection / junction-switching paths were verified via static inspection and `x86_64-pc-windows-gnu` cross-compilation, not executed on a live Windows machine (`pwsh` is not installed on this Linux host).
- **Live GitHub download test**: `scripts/install.sh` was verified end-to-end against a local mock release archive via `OSMINIAI_DOWNLOAD_BASE=file://...`; `scripts/test-install.sh` against the live GitHub release was not run here.

## Finish pass

### Changes
- **Richer agent instructions block (`src/connect.rs`)**:
  - Replaced the thin `block()` body with a generic, concise (20-line), version-stamped (`env!("CARGO_PKG_VERSION")`) quick guide between the existing `<!-- osminiai:instructions:start vX.Y.Z -->` and `<!-- osminiai:instructions:end -->` markers.
  - Covers what OSminiAI is, how to read the full versioned guide (`osminiai://guide`, `osminiai_guide`, `osminiai guide` / `--format json`), a workflow using verified `mcp::tool_catalog()` tools (`kernel_info`, `vfs_list`, `vfs_read`, `vfs_search`, `vfs_write`, `snapshot_create`, `snapshot_diff`, `snapshot_rollback`, `skills_list`, `skills_run`, `adapters_list`, `headless_browser_observe`, `headless_browser_interact`, `headless_browser_screenshot`, `headless_blender_render`, `headless_blender_python`, `headless_custom_run`, `native_run`), CLI equivalents (`osminiai guide`, `osminiai connect --list`), and safety guidance.
  - Updated `connect::tests::instruction_roundtrip_and_contents` to assert version stamping, line budget, key content, marker replace/remove roundtrip, and that every mentioned MCP tool exists in `crate::mcp::tool_catalog()`.
- **Pre-switch health check and automatic rollback (`src/auto_update.rs`)**:
  - Added `health_check_binary()` running the staged binary (`staged/osminiai[.exe]` for managed installs, `staged` for unmanaged) with `--version` (`OSMINIAI_NO_UPDATE=1`, stdin null, stderr null, bounded stdout capture, 20s timeout, `CREATE_NO_WINDOW` on Windows) and verifying exit success and matching version output.
  - If the health check fails, `apply_staged_with()` does not switch: it discards `dir/staged`, clears `state.staged`, prints a short note to stderr, and keeps running the current version.
  - After switching, if launching the new binary fails (Unix `exec` error or Windows spawn/status error), `rollback_after_failed_launch()` switches back to the previously recorded release, removes the broken version dir (for managed installs), prints a short note to stderr, and continues running the current process on the old version.
  - Kept `osminiai update --rollback` working (including when auto-update is off, and resilient if `current/.osminiai-version` is missing).
  - Added unit tests `health_check_validates_good_broken_and_non_executable_binaries`, `broken_staged_update_is_discarded_without_switching`, and `failed_launch_after_switch_automatically_rolls_back`.
- **Resilient managed launcher (`scripts/install.sh`)**:
  - Updated the generated launcher (keeping the exact `# OSminiAI managed launcher` uninstall marker) so that if `current/osminiai` is missing, not executable, or fails with exit 126/127 and fails a `--version` check, it falls back to the newest other version under `versions/` (semver-sorted) that has an executable `osminiai`, prints a stderr note instructing the user to run `osminiai update --rollback`, and execs the fallback so its exit status is preserved.
  - Left `scripts/install.ps1` unchanged because Windows puts the `current` directory junction directly on `PATH` without a generated launcher script; adding a wrapper shim there would not be simple or safe, and `auto_update.rs` already protects Windows via the pre-switch health check and post-switch launch-failure rollback.

### Test Results
- `cargo test` (via `/workspace/shared/heavy-job.sh`): **all passed** (269 lib unit tests + all integration tests), zero warnings.
- `cargo build --release --target x86_64-pc-windows-gnu` (via `/workspace/shared/heavy-job.sh`): **succeeded**, zero warnings.
- `sh -n scripts/install.sh` and isolated temp-HOME tests under `/workspace/vd110-finish/agy-home`: **passed**, verifying resilient launcher fallback (bad interpreter, non-executable, semver ordering, exit-code propagation, healthy exit-127 pass-through, marker-based uninstall), `connect --instructions` / `disconnect --instructions`, and real-binary end-to-end rejection of a broken staged release plus `osminiai update --rollback` recovery through a broken `current` symlink.
