# OSminiAI workspaces and jobs

## Use OSminiAI first

**Use OSminiAI's built-in features whenever they can do the job.** OSminiAI's browser, workspace, snapshots, skills, portable tools and Team features are designed to work together. Check what OSminiAI offers before reaching for a separate tool. See [the list of OSminiAI features](agents.md#use-osminiai-first) for web page pictures and controls, other browser work, picture checks, restore points, repeated jobs, portable tools, troubleshooting, Team updates, saving and sending files, and choosing an AI model.

- **Logged-in websites:** Use OSminiAI for websites that need a sign-in too. **Keep logins** remembers website sign-ins. It is off by default and needs the owner's agreement. During setup, offer to turn it on instead of using a separate browser. Turn it on with `osminiai host keep-login <session>` or **Keep logins** in **Host settings**. The owner signs in once per site inside OSminiAI's private browser profile for that session (a website may ask again later). Anyone using that session can act as the signed-in user. To remove the saved logins and turn this off, with the owner's OK, use **Forget logins** in **Host settings** or `osminiai host forget-logins <session>`.
- **When to use another tool:** When OSminiAI cannot do a job, use another tool and explain why. **Known problem on Linux ARM64 (1.9.16):** this download does not include OSminiAI's own browser or the VROOOM renderer. If Chromium or another compatible browser is already installed on the computer, OSminiAI uses that browser, so keep using OSminiAI's browser commands. Without VROOOM, the browser draws 3D graphics itself. Only if no compatible browser is available should you use another tool for browser work, and explain why. Keep following the existing safety, privacy, approval and cost rules.

Use this guide for sessions, virtual filesystems (VFS), locks, snapshots and undo, mounts and writable projects, native processes, Wasm, HTTP fetch, tasks, shared memory, MCP resources/prompts, `demo`, and `bench`. For host rules (`host set`, `host preset`, `host options`, `host decide`) and browser/adapter tools, see [agent-automation.md](agent-automation.md).

All CLI commands accept `--home <DIR>` (default `$OSMINIAI_HOME` or `./.osminiai`), `--session <ID>` (default `default`), `--mount-ro <HOST_PATH>:<ALIAS>`, and `--memory-only`.

## Sessions (`kernel_info`, `session_create`, `session_list`)

**When to use:** Inspect boot info and sessions (`kernel_info`), or open a separate session workspace with custom capabilities (`session_create`).

**Example:**

```sh
osminiai --session worker-1 vfs write plan.txt "step 1"
# MCP: session_create(id="worker-1", name="worker-1", allow_exec=false, allow_net=false, allow_wasm=true)
```

**Returns:** `kernel_info` gives `{"name":"osminiai","version":"...","boot_ms":N,"sessions":[...]}`. `session_create` gives `{"id":"...","name":"...","caps":{...},"workspace":"..."}`.

**Limits:** `default` starts at boot with all capabilities on. `session_create` is in-memory per `mcp`/`serve` process; CLI creates `--session` on demand. `session_create` accepts `id`, `name`, `read_only`, `allow_net`, `allow_exec`, `allow_wasm`, `vfs_read`, `vfs_write`, `allow_adapters`; omit `id` for a UUID.

**When NOT to use:** Do not treat sessions as isolation against allowed native commands, which run as your OS user.

Tools: `kernel_info()` returns boot info and sessions; `session_list()` lists active sessions and capabilities.

## Workspaces and VFS (`osminiai vfs`, `vfs_*`)

**When to use:** Read, write, search, list, stat, diff, and delete files under `<home>/sessions/<id>/workspace`.

**Example:**

```sh
osminiai vfs write notes/todo.txt "item 1"
osminiai vfs append notes/todo.txt $'\nitem 2'
osminiai vfs search "item" "*.txt"
osminiai vfs read notes/todo.txt
```

**Returns:** `osminiai vfs read` prints text; `write`, `append`, and `delete` exit `0` silently; `list`, `search`, and `stat` print JSON; `glob` prints paths; `diff` prints unified diff. MCP returns JSON (`vfs_read`: `{"path":"...","content":"..."}`).

**Limits:** `16 MiB` (`16777216` bytes) read cap. Paths reject `..`, NUL, symlinks, hardlinks (`nlink != 1`), Windows reserved names (`NUL`, `AUX`, `PRN`, `CON`, `COM1`..`9`, `LPT1`..`9`), `:`, and trailing `.`/space. `osminiai vfs write` needs `CONTENT`, `--from-file <PATH>`, or `--stdin`. `vfs_search` and `vfs_diff` cover workspace files only (not `mounts/*`). `osminiai vfs search` takes `<QUERY> [PATTERN]`; MCP `vfs_search` takes `pattern` (`"**"` default) and `query`. With delete approvals on in `approvals.json`, deletes wait up to `timeout_ms` (`60000` default) for `approvals_decide`.

**When NOT to use:** Do not read files over `16 MiB` via VFS; pass `mounts/<alias>/...` paths to adapters.

Commands and tools: `osminiai vfs` (`osminiai vfs read`, `osminiai vfs write`, `osminiai vfs append`, `osminiai vfs delete`, `osminiai vfs list`, `osminiai vfs glob`, `osminiai vfs search`, `osminiai vfs stat`, `osminiai vfs diff`) and `vfs_read`, `vfs_write`, `vfs_append`, `vfs_delete`, `vfs_list`, `vfs_glob`, `vfs_search`, `vfs_stat`, `vfs_diff` (`vfs_write`/`vfs_append`/`vfs_delete` accept `owner`).

## Cooperative locks (`lock_acquire`, `lock_release`, `lock_list`)

**When to use:** Prevent concurrent agents in one session from overwriting a file, subtree, or workspace.

**Example:**

```json
{"name":"lock_acquire","arguments":{"owner":"agent-a","path":"notes/todo.txt","ttl_secs":300}}
```

**Returns:** `lock_acquire` returns `{"owner":"agent-a","path":"notes/todo.txt","expires_at_ms":...}`; `lock_list` returns `{"locks":[...]}`; `lock_release` returns `{"released":true}`.

**Limits:** Enforced across `vfs_write`, `vfs_append`, `vfs_delete`, `snapshot_rollback`, and `wasm_run` via `<home>/sessions/<id>/leases.json` and an OS file lock. `owner` is 1–128 bytes; `ttl_secs` is `1..86400` (`300` default). Omit `path` to lock the whole session; overlapping case-insensitive prefixes conflict for other owners; max `1024` locks/session; workspace only (not `mounts/*`). Same `owner` + `path` renews TTL.

**When NOT to use:** Do not lock a path without passing the same `owner` to `vfs_write`, `vfs_append`, and `vfs_delete`, or writes fail with a conflict.

Tools: `lock_release(owner, path, session)` frees a lock; `lock_list(session)` lists unexpired locks.

## Snapshots and undo (`osminiai snapshot`, `snapshot_*`, `osminiai host undo`)

**When to use:** Save a content-addressed workspace checkpoint before edits, diff against `WORKSPACE` or another snapshot, or restore a bound project checkpoint (`osminiai host undo`).

**Example:**

```sh
osminiai snapshot create before-edit
osminiai vfs write notes/todo.txt "broken"
osminiai snapshot diff before-edit
osminiai snapshot rollback before-edit
```

**Returns:** `create` and `rollback` give `{"id":"snap-...","name":"...","created_ms":N,"file_count":N,"total_bytes":N}`. `list` gives a JSON array. `diff` gives `[{"path":"...","kind":"added|changed|removed","detail":"..."}]`. `osminiai host undo <ALIAS> <ID>` gives `{"restored":"<ID>","trash":"<home>/trash/<uuid>"}`.

**Limits:** SHA-256 blobs live in `<home>/sessions/<id>/blobs` and manifests in `snapshots/`. `snapshot_diff` compares `left` vs `right` (`"WORKSPACE"` default). `snapshot_rollback` deletes post-snapshot files and fails on conflicting locks. Omitting `name` uses local AI or a fallback name. Bound projects auto-checkpoint before edits/deletes (`32 MiB`/file, `256 MiB` total max); `osminiai host show` lists checkpoints, and `osminiai host undo` fails under `OSMINIAI_AGENT_COMMAND`.

**When NOT to use:** Do not expect `osminiai snapshot` to save `mounts/*`; snapshots cover `workspace/` only.

Commands and tools: `osminiai snapshot` (`osminiai snapshot create`, `osminiai snapshot list`, `osminiai snapshot diff`, `osminiai snapshot rollback`), `osminiai host undo`, and `snapshot_create`, `snapshot_list`, `snapshot_diff`, `snapshot_rollback`.

## Mounts and writable projects (`osminiai mounts`, `mounts_list`, `osminiai host bind`)

**When to use:** Read host folders at `mounts/<alias>/...` without copying (`mounts add` or `--mount-ro`), or bind a writable project (`osminiai host bind`).

**Example:**

```sh
osminiai mounts add /absolute/path/to/assets assets
osminiai mounts list
osminiai vfs list mounts/assets
osminiai mounts remove assets
```

**Returns:** `add` and `remove` print `{"alias":"...","host_path":"..."}`. `mounts list` and `mounts_list` return a JSON array (writable projects add `"writable":true,"ask":true|false`).

**Limits:** Aliases allow `[A-Za-z0-9_-]` only. Filesystem roots, escaping symlinks, and paths overlapping `<home>/team`, `private-secrets`, or `team-client` (when secrets/Team/remote MCP exist) are rejected. `--mount-ro` is per-process; `mounts add` persists to `<home>/mounts.json`. Read-only mounts allow `vfs_read`, `vfs_list`, `vfs_glob`, `vfs_stat`. `osminiai host bind <ALIAS> <PATH> [--ask]` allows `vfs_write`, `vfs_append`, `vfs_delete`, and `cwd: "mounts/<alias>[/subdir]"` on `native_run`/`native_start`; bound projects cannot overlap each other or `<home>`, and `osminiai host bind` / `osminiai host unbind` fail under `OSMINIAI_AGENT_COMMAND`.

**When NOT to use:** Do not write to a read-only mount or delete `mounts/<alias>` itself.

Commands and tools: `osminiai mounts` (`osminiai mounts list`, `osminiai mounts add`, `osminiai mounts remove`), `osminiai host bind`, `osminiai host unbind`, and `mounts_list`.

## Native processes (`osminiai run`, `native_*`)

**When to use:** Run policy-gated commands in the workspace (or bound project `cwd` via MCP), foreground (`osminiai run -- ...`, `native_run`) or background (`native_start`).

**Example:**

```sh
osminiai run -- hostname
```

**Returns:** `osminiai run -- <PROGRAM> [ARGS...]` streams output and exits with the child's code. `native_run` gives `{"program":"...","args":[...],"status":N,"stdout":"...","stderr":"...","timed_out":false,"truncated":false}`. `native_start` gives `{"id":"<uuid>"}`.

**Limits:** Default allowlist permits `echo`, `hostname`, `whoami`, `uname`, `pwd`, `true`, `false`, `sleep`, `cat`, `head`, `wc`, `ls`, `dir`, `type`, `ver`, `where`, `ping` (`hostname.exe` on Windows); denylist blocks `rm`, `del`, `format`, `shutdown`, `reboot`, `mkfs`, `dd`, `sudo`, `su`. Other commands, `native_start`, `stdin`, or `cwd` need `host set`/`host preset` rules. Child env sets `OSMINIAI_AGENT_COMMAND=1`, blocks OSminiAI binaries, and scrubs secrets (`256 KiB` stdout/stderr cap each). Foreground timeout defaults to `600000` ms (`10` min; callers can shorten only). `native_start` has no default timeout (unless positive `timeout_ms` is set), caps at `32` running jobs, and stops on exit.

**When NOT to use:** Do not use `osminiai run` for background jobs, `stdin`, or `cwd`; use `native_start`/`native_run`.

Tools: `native_list(session)`, `native_log(id, session)`, and `native_stop(id, session)`.

## Wasm sandbox (`osminiai run --wasm|--wat`, `wasm_run`)

**When to use:** Run untrusted compute in a `wasmi` Wasm/WASI sandbox with `workspace/` preopened as `.`.

**Example:**

```sh
osminiai run --wat answer.wat --func answer
# MCP: wasm_run(wat="(module (func (export \"add\") (param i32 i32) (result i32) local.get 0 local.get 1 i32.add))", func="add", func_args=[19,23])
```

**Returns:** CLI prints stdout, stderr, and any return value (`I32(42)`). `wasm_run` returns `{"stdout":"...","stderr":"...","exit_code":0,"fuel_consumed":N,"duration_ms":N,"result":"I32(42)"}`.

**Limits:** Defaults: `50_000_000` fuel, `16 MiB` memory (`16777216` bytes), `5000` ms timeout, `256 KiB` stdout/stderr cap; WASI preopens workspace as `.` with no network or host filesystem access. Exports default to `_start`, `run`, or `main`. CLI `osminiai run` reads a host `--wasm`/`--wat` file with no arguments, so `--func` requires zero-parameter exports. MCP `wasm_run` takes `wat`, `path` (VFS), or `wasm_hex`, plus `func_args` (`i32` array), `args`, and `stdin`. Fails on conflicting locks.

**When NOT to use:** Do not use Wasm when host binaries or network access are needed.

## HTTP fetch (`http_fetch`)

**When to use:** Make HTTP(S) requests from MCP with domain policy checks, HTML-to-text extraction, and VFS saving.

**Example:**

```json
{"name":"http_fetch","arguments":{"url":"http://127.0.0.1:8080/","extract_text":true}}
```

**Returns:** `{"status":200,"headers":{...},"body":"...","text":"...","truncated":false,"bytes":N}` (`body` is base64 if `response_base64: true`).

**Limits:** Default policy allows `http://` and `https://` (`allow_domains: ["*"]`, `block_domains: []`), `10000` ms timeout, `5` redirects, and `2 MiB` (`2097152` bytes) response cap (`save_to` errors if truncated). Request bodies (`body`, `body_base64`, `body_file`) cap at `16 MiB`. Secret header bindings attach per origin with redirects/proxies off and scrub secrets. `extract_text` defaults to `true`. No `osminiai http` CLI exists.

**When NOT to use:** Do not use `http_fetch` for JS pages; use `osminiai browser` / `headless_browser_*` ([agent-automation.md](agent-automation.md)).

## Tasks and scheduling (`task_submit`, `task_status`, `task_list`, `task_cancel`, `task_wait`)

**When to use:** Queue priority/dependency jobs or recurring schedules in `mcp` or `serve` (`4` workers).

**Example:**

```json
{"name":"task_submit","arguments":{"name":"write-note","priority":5,"payload":{"kind":"tool","tool":"vfs_write","arguments":{"path":"out.txt","content":"done"}}}}
```

**Returns:** `task_submit`, `task_status`, `task_cancel`, and `task_wait` return a `Task` (`id`, `session_id`, `name`, `priority`, `deps`, `payload`, `status`, `result`, `error`, `created_ms`, `started_ms`, `finished_ms`, `next_ms`, `runs`). `task_list` returns an array.

**Limits:** `payload.kind` accepts `tool` (`native_run`, `skills_run`, `vfs_read`, `vfs_write`, `vfs_append`, `vfs_list`, `vfs_stat`, `vfs_glob`, `vfs_search`, `http_fetch`, `memory_set`, `memory_get`, `wasm_run`, `snapshot_create`), `command` (`program`, `args`), `skill` (`name`, `vars`), `echo`, `sleep` (`ms`), `vfs_write`, `memory_set`. `payload.schedule` takes `{"interval_ms":>=1000}` or 5-field UTC `{"cron":"*/5 * * * *"}`, requires `default` session, forbids `deps`, persists in `<home>/schedules.json`, and keeps `16` `runs`. `task_wait` defaults `timeout_ms` to `5000`. Unscheduled tasks stay in memory only.

**When NOT to use:** Do not expect unscheduled tasks to survive process exit.

Tools: `task_status(id)`, `task_list(session)`, `task_cancel(id)`, `task_wait(id, timeout_ms)`.

## Memory and pub/sub (`memory_set`, `memory_get`, `memory_delete`, `memory_search`, `memory_publish`)

**When to use:** Store JSON key-value state in `<home>/memory.redb`, search entries, or publish an event.

**Example:**

```json
{"name":"memory_set","arguments":{"namespace":"plan","key":"step","value":{"n":1},"tags":["todo"],"ttl_ms":60000}}
```

**Returns:** `memory_set`/`memory_get` give `{"namespace":"...","key":"...","value":...,"tags":[...],"created_ms":N,"updated_ms":N,"expires_ms":N|null}`. `memory_search` returns entries; `memory_delete` gives `{"deleted":true|false}`; `memory_publish` gives `{"topic":"...","payload":...,"timestamp_ms":N,"source":"<session>"}`.

**Limits:** `namespace` defaults to `"default"`. Persists in `<home>/memory.redb` unless `--memory-only` is set. Entries with `ttl_ms` expire lazily on `get`/`search`. `memory_set` and `memory_delete` emit internal `EventBus` messages on `memory.<namespace>` (capacity `1024`). No MCP/CLI subscriber exists; `memory_publish` also logs a `pubsub` event on `GET /v1/activity` and `GET /v1/events` (SSE).

**When NOT to use:** Do not store credentials in shared memory; use `osminiai host secret` ([agent-automation.md](agent-automation.md)).

Tools: `memory_get(key, namespace, session)`, `memory_delete(key, namespace, session)`, `memory_search(namespace, query, session, tag)`, `memory_publish(topic, payload, session)`.

## MCP resources and prompts

**When to use:** Read workspace files or the built-in guide via `resources/list` and `resources/read`, or load prompt templates via `prompts/list` and `prompts/get`.

**Example:**

```json
{"jsonrpc":"2.0","id":1,"method":"resources/read","params":{"uri":"osminiai://guide"}}
{"jsonrpc":"2.0","id":2,"method":"prompts/get","params":{"name":"workspace-review","arguments":{"goal":"check config"}}}
```

**Returns:** `resources/list` returns `osminiai://workspace/<session>/<path>` (percent-encoded, `default` unless `params.session` is set) and `osminiai://guide`. `resources/read` returns `text/markdown`, `text/plain`, or base64 `application/octet-stream`. `prompts/list` and `prompts/get` serve `osminiai_guide`, `workspace-review`, `change-plan`, `skill-match`.

**Limits:** Workspace resources cap at `1 MiB` (`1048576` bytes), skip `mounts/*`, symlinks, hardlinks, and secret paths, and scrub secrets. `resources/templates/list` returns `-32601`. Prompts accept only optional string `goal`.

**When NOT to use:** Do not load `osminiai://guide` or `osminiai_guide` routinely; it dumps over `33 KB` into context.

## Save, Download and Send (`offer_file`)

**When to use:** Save a copy of a workspace file, folder, agent message, whole agent chat, Team post/message, attachment, or saved run output into the workspace; download it to the computer or phone in use; or send it to another in-app agent, Team chat, or a paired device.

**Actions in the dashboard:**

- **Save to workspace:** Saves a copy inside `<home>/sessions/<id>/workspace` (default folder `saved/`). Existing files are never overwritten; if a name is already taken, OSminiAI picks the next free name such as `name (2).md` and reports the final path.
- **Download:** Starts a normal file download to your browser's or the OSminiAI desktop window's Downloads folder (`Content-Disposition: attachment` with `application/octet-stream` and `nosniff`, so saved HTML or SVG never runs in the dashboard). There is no "Open folder" button because the web page cannot open your OS file manager directly. On phones and browsers that support file sharing (`navigator.canShare`), an optional **Share…** action is offered for files up to `25 MiB`.
- **Send:** Lets you choose another in-app agent, Team chat, or a connected device (paired phones and paired bots reach files through Team chat; the Mini phone app displays pictures and tells you to open other files on the PC). The dialog shows what will be sent, the recipient, and warnings (including online/cloud model warnings and a stronger warning when sending from a `local-private` agent to an online agent), and requires a manual **Confirm** click. Retrying reuses the same request ID so a send is never duplicated.

**Formats and limits:**

- Single replies and Team messages export as `.md` or `.txt` (and as a code file when the reply is a single fenced code block). Whole agent chats export as `.md` or `.json`. Workspace files export byte-for-byte; folders or multiple selected files export as a streamed `.zip` (symlinks inside folders are refused).
- Limits: Team chat and connected devices accept up to `8 MiB` of files in total; sending to an in-app agent copies the file to `received/<agent name>/` and adds a note to that agent's chat, up to `64 MiB`; ZIP exports accept up to `1 GiB` of input; single-file downloads and saves stream up to `4 GiB`.
- Content: Save, Download and Send do not block a file because of what it contains. Anything the person picks, including 18+ or private content, can be saved, downloaded and sent.
- Passwords and keys: A workspace file whose name looks like it holds passwords or keys (`.env`, `.env.*`, `*.key`, `*.pem`, `id_rsa`, `id_ed25519`, `credentials.json`, `auth.json`, or a name containing `token`, `secret` or `password`) is not refused. The person sees one warning that names the file and says it may contain passwords or keys, then can continue with one click. A folder or multi-file selection lists every such file in that same warning. Download, save and send requests without that confirmation are rejected until the person accepts it, and the file then goes through unchanged.
- Technical protections: Path traversal, symlinks, hardlinks and `mounts/*` are refused, so nothing outside the workspace can be read. OSminiAI's own internal files stay out of reach even if a copy sits in the workspace: `connection.json`, `team-client`, `private-secrets`, `agents.json` and `share-offers.json`. Sending still needs the person's own click. An agent can offer a file with `offer_file`, but it cannot send or approve a send by itself. Share routes exist only on the local dashboard router and are not exposed on the remote listener.
- Send warns once and leaves the content decision to the owner. Team chat and connected devices show who can see the post. Only an agent using an outside online model gets the warning about that service's rules and possible account limits or bans.
- Chat, Team text, and run-output exports still run through secret redaction and report how many pieces were hidden. Workspace files are copied as their original bytes.

**Agent tool (`offer_file`):**

In-app agents with PC Access set to `read-only`, `ask`, or `auto` (not `off`) can call `offer_file` with `path` (a workspace file) or `text` (content to offer), plus optional `name` and `note`. `offer_file` is read-only: it only records an offer in `<home>/share-offers.json` for the **Offered by your agents** list on the Agents panel. It never writes workspace files or sends anything on its own; the owner chooses Save, Download, Send (with confirmation), or Dismiss.

## Demo and benchmark (`osminiai demo`, `osminiai bench`)

**When to use:** Run a self-check and micro-benchmark (`osminiai demo`), or run head-to-head benchmarks against directory copy, Git, native scripts, and Docker (`osminiai bench`).

**Example:**

```sh
osminiai demo
osminiai bench --quick --json
```

**Returns:** `osminiai demo` prints latencies (`boot_us`, `vfs_write_us`, `snapshot_us`, `rollback_us`, `wasm_add_us`, `wasm_hello_us`, `scheduler_ms`, `memory_us`). `osminiai bench` prints Markdown (`--json` for JSON) with host info, medians/p95s, comparisons, and density.

**Limits:** `osminiai demo` runs `--memory-only` with `4` workers (`<home>/demo` if `--home` ends with `.osminiai`, else `<home>`); `--interactive` waits for Enter. `osminiai bench` writes in `<home>/bench`; `--quick` reduces counts and skips browser checks.

**When NOT to use:** Do not pass `--interactive` in scripts or publish `--quick`/debug `bench` numbers as release figures.

Back to [the agent guide](agents.md).
