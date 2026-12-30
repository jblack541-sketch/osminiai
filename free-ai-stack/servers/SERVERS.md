# Servers: your spare PC, Altare, Oracle, and moving files between them

Plain guide for people. OSminiAI can keep your agents running while your main PC is off. Your own computers come first.

## Which server? (your own computers first)

| Choice | Card | Billing | How long |
| --- | --- | --- | --- |
| Your own spare PC or laptop | No card | Nothing except electricity | As long as it stays on |
| Altare container (Always Free) | No card | No billing unless you buy extras or turn on automatic top-up | No end date listed; small host, no uptime promise. Free limits: 4 GiB RAM, 125% CPU, 15 GiB disk, 1 app. Before hosting works, the owner must verify a phone (Altare Android app, or iPhone/iPad at https://console.altare.gg/verify-phone) or make a purchase, and starting apps also needs a linked Matador account |
| Oracle Cloud Always Free | Card asked only to check who you are | Free Arm allowance; do not upgrade to paid | No end date, but Oracle may reclaim a server idle for 7 days |

See the list any time: `osminiai servers options`. OSminiAI never creates accounts, types card details or upgrades plans.

## Use this computer as my server (spare PC or laptop)

1. On the spare computer, open OSminiAI and go to **Free AI Stack > Servers and your computers**, then press **Use this computer as my server**. Or run `osminiai servers setup` to see the plan, then `osminiai servers setup --yes`.
2. OSminiAI checks memory, disk and processor type and warns if there is less than 2 GB of memory (`osminiai servers preflight`).
3. It tells you if sleep or hibernate may be on, and how to turn it off:
   - Windows: Settings > System > Power, set sleep when plugged in to **Never**. On a laptop set "closing the lid" to **Do nothing**.
   - Linux: `sudo systemctl mask sleep.target suspend.target hibernate.target hybrid-sleep.target`. On a laptop set `HandleLidSwitch=ignore` in /etc/systemd/logind.conf.
4. It starts OSminiAI automatically: a **systemd user service** on Linux (`osminiai-server`), or a **startup task** on Windows ("OSminiAI Server"; if Windows needs administrator rights it uses your Startup folder instead, which starts when you sign in).
5. It turns on the Team link without opening router ports, and writes the guides that AI tools read.
6. To undo: `osminiai servers remove-setup --yes`. Your data stays.

Linux spare computers can also be installed or repaired from your main PC over Tailscale with the existing cloud installer, using the spare's Tailscale address (starts with 100.):
`python3 cpu-box/cloud-server.py install --address 100.x.y.z --user <login name> --yes`

## Connect servers and move files

Every computer or server gets its own private **link key**. Nothing is opened to the internet; the other side is reached through the Team link (Tailscale).

1. On the server: `osminiai servers link-code`. The private code is saved to a file (not shown on screen). Move that file to your PC privately (USB stick, or your own file sharing).
2. On your PC: `osminiai servers add --name spare --code-file <file>`. If the code has no address, add `--url http://100.x.y.z:7429`.
3. See them: `osminiai servers list`.

| What | Command |
| --- | --- |
| Send a file or folder | `osminiai servers send --to spare --from agents/demo --dest received/demo` |
| Pull a file or folder | `osminiai servers pull --from spare --path agents --dest backups/spare-agents` |
| Sync a folder | `osminiai servers sync --with spare --local backups --remote backups --mode two-way` |
| Back up agent data to this PC | `osminiai servers backup --from spare` |
| Look at files on a server | `osminiai servers files --on spare --path agents` |
| Manage a container without SSH | `osminiai servers control --on altare status` (also `logs`, `restart`) |

- Paths are inside the OSminiAI data folder unless you share another folder with `osminiai servers root --add name=/folder` and use `name:path`.
- Transfers go in pieces, show progress, continue where they stopped if interrupted, and every file is checked with SHA-256.
- Sync never deletes files. With `two-way`, if the same file changed on both sides, both copies are kept by default (`--conflicts keep-both`); the other copy gets `.conflict-...` in its name. Other choices: `local` or `remote`.
- Link keys, saved connections and .env files cannot be written over the link.
- The dashboard panel **Servers and your computers** does the same things.

Back up agent data before a server is deleted, a trial ends, or a container is removed.

## AI guides on servers

Every server OSminiAI sets up writes the files AI tools read: AGENTS.md and CLAUDE.md in the home and workspace, GEMINI.md and MCP settings where those tools are present, and a short login note. They say OSminiAI is installed, how to install or repair it, and when to use each feature. Refresh them with `osminiai servers guides --yes`. When OSminiAI updates, guides that were not edited are refreshed. One line for a bare Linux machine:
`curl -fsSL https://osminiai.org/install.sh | sh && osminiai servers guides --yes`
