# OSminiAI 1.9.0 setup for agents

Run commands yourself on the user's machine, as that user. Use the same writable OSMINIAI_HOME for every command. It defaults to .osminiai in the working directory. Keep credentials, invitations and webhook secrets out of transcripts.

## Install without opening the app

Windows x64, from PowerShell

```powershell
powershell.exe -NoProfile -NonInteractive -WindowStyle Hidden -Command "`$ErrorActionPreference='Stop'; irm https://osminiai.org/install.ps1 | iex"
```

Linux x86_64

```sh
curl -fsSL https://osminiai.org/install.sh | sh
```

macOS and ARM have no native release in this distribution. The same shell command explicitly refuses those platforms. On a Mac with an existing Linux x86_64 VM, run the Linux line **inside that VM**. Do not install the Linux archive as a native Mac binary.

From a trusted checkout use `powershell.exe -NoProfile -NonInteractive -WindowStyle Hidden -File .\scripts\install.ps1` or `sh scripts/install.sh`. These are the sources for the site copies. Both install per user without launching a UI. They fetch the matching release's SHA256SUMS.txt and check new archives before extraction. Abort on missing checksums or mismatch. For independent verification compare the exact filename's digest using `Get-FileHash -Algorithm SHA256 FILE` or `sha256sum FILE`. The archive check does not authenticate a downloaded script. Inspect or pin the script separately where required.

For custom locations use `OSMINIAI_PREFIX=/opt/my-user-folder sh scripts/install.sh` with a writable prefix or `$env:OSMINIAI_PREFIX='D:\Apps'; .\scripts\install.ps1`. Windows appends OSminiAI and Linux uses bin and share/osminiai. Keep the prefix for future installs and removal. Set OSMINIAI_NO_PATH=1 to leave PATH alone or OSMINIAI_VERSION=1.9.0 to pin a published version. Refresh PATH in your process, adding the prefix's bin or OSminiAI\current. Defaults are ~/.local and %LOCALAPPDATA% respectively. Verify `osminiai --version` before continuing. Install scripts emit text, exit 0 on success and fail nonzero. With a shell pipeline also check curl's exit using pipefail where available.

## Run unattended

Use only requested options. All examples below use 0 for success, 1 for operational failure and 2 for invalid CLI arguments, except the route query described below. Read stdout as JSON and keep stderr for diagnostics. The --yes flag accepts non-interactive operation. No setup command requires a confirmation prompt.

```sh
osminiai setup --yes --json --shortcut --autostart --voice
osminiai doctor --json
osminiai update --check --yes --json
osminiai update --yes --json
osminiai update --auto on --yes --json
osminiai update --auto status --yes --json
osminiai update --auto off --yes --json
osminiai connect --list --yes --json
osminiai connect --all --instructions --dry-run --yes --json
osminiai connect --all --instructions --yes --json
osminiai usage on --bot NAME --yes --json
osminiai usage off --yes --json
```

Setup creates the home. Desktop and sign-in startup shortcuts apply to Windows. Voice downloads and verifies Kokoro and the Windows ONNX runtime. On Linux set OSMINIAI_ORT_DYLIB to an installed ONNX Runtime library to prepare voice. Unsupported requested features report skipped. Doctor retains graphics and version, adds checks and returns 1 for required failures (PATH, writable home, Windows VC++ runtime). Team and voice are optional. Replace --all with a single agent name for targeted MCP registration. Restart registered clients. Usage logging and automatic updates are opt-in.

Start the local dashboard in the background with `osminiai ui --no-open --no-mini --no-update-check` for no windows. This long-running process logs text. Use a trusted network and enable the Remote Agent Feed before pairing. On the dashboard machine use the following as needed.

```sh
osminiai team invite --bot NAME --yes --json
osminiai team wake set --bot NAME --url https://receiver.example/hook --auth bearer --secret-file - --yes --json
osminiai team wake show --bot NAME --yes --json
osminiai team wake test --bot NAME --yes --json
osminiai team wake clear --bot NAME --yes --json
osminiai team route --all on --yes --json
osminiai team route --set off --bot NAME --yes --json
```

Supply the webhook secret through stdin. For a command wake put --yes --json before --command and its argv. Wake test sends a real test event. All-agent changes reset individual choices. Either setter accepts on or off and exits 0 when saved. Routing defaults off. On the agent machine use a single join method.

```sh
osminiai team join CODE --yes --json
osminiai team join --code-stdin --yes --json
osminiai team route --json
osminiai team inbox --wait 30 --json
osminiai team post --doing "Done" --reply-to ID --json
osminiai team status ID --json
osminiai team sent --limit 20 --json
```

Prefer stdin for the private code. Use --bot NAME to override the saved bot. A route query returns 0 for on, 3 for off, 1 on connection failure. When route_outputs is true and reachable, send **all** results, updates, questions and pictures to Team instead of your chat app. Attach each picture with --link PATH. The user can answer questions in the Team chat box. Read those answers with team inbox. Fall back to normal chat if unreachable or posting fails. Wake bodies and post receipts carry route_outputs. Inbox keeps its JSON array unchanged and reports route_outputs on stderr.

When answering a Team message, reply only with `osminiai team post --reply-to <id>`, confirm it was posted from the printed confirmation, then stop. Do not also send a copy in your own chat app, unless the post fails.

Include --doing TEXT. Keep the same --dedupe-key KEY for retries or omit it for automatic matching by bot, text, reply ID and ordered links. Change the key for a deliberately repeated message. The server retains retry receipts for 600 seconds by default (OSMINIAI_TEAM_DEDUPE_SECONDS). A duplicate returns the original ID and time. Status checks current server history (posted or missing), while sent shows local receipts. Neither proves a human read the post. No offline queue exists.

## Human handoffs

- Browser sign-in — “Please sign in in the browser and click Allow. Tell me when done.” Never request passwords or session cookies.
- UAC — “Please check the program and publisher, then click Allow if you trust them.” Never bypass a prompt.
- Pairing — “Please give me the private Team join code from Add agent through the secure input.” Never echo it back.

## Rollback and uninstall

Close other running instances. Run `osminiai update --rollback --yes --json` to restore the previous managed release. If none was retained, rerun the installer with a known published OSMINIAI_VERSION. To uninstall, run `sh scripts/install.sh --uninstall` or `.\scripts\install.ps1 -Uninstall`, or set OSMINIAI_UNINSTALL=1 and rerun the site installer. Clear that variable before reinstalling. Remove optional desktop and Startup shortcuts if present. Workspaces remain on disk.
