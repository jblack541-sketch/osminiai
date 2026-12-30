# Altare container (OSminiAI)

Altare can run a Docker image as a **Docker App**. This image holds OSminiAI, the bundled browser, VROOOM, the Tailscale helper and the Python environment for the switchboard.

## What Altare's docs say (checked Dec 30, 2026)
- Docker Apps run images for **linux/amd64**. A multi-platform image uses its amd64 build.
- Set **Data folder** to `/data`. Only that folder is kept when the image is deployed again.
- **Port**: leave empty for workers, or set it to the health port. If a port is set, Altare gives the app a public HTTPS address. Our image answers only `/health` there, never the dashboard.
- The image runs as its own user. Mounting file systems, changing the network or using devices does not work, so Tailscale runs in userspace (no TUN device).
- SFTP is available for apps not deployed from GitHub.
- Terms (updated Dec 12, 2026) ban "public proxies or VPNs, or tools designed to hide abuse or evade bans". Our Tailscale use is a private link between the owner's own devices only: it is not an exit node, not a subnet router, and forwards nothing for anyone else. It is still a VPN-type technology, so if Altare reads the rule broadly there is some doubt. Ask Altare support before relying on it.

## Deploy (owner does this; nothing is deployed without the owner's OK)
1. Build and publish the image from CI, or use an image the owner chooses. The image must be pullable by Altare (public registry, or private with a login).
2. Altare console > Apps > New app > Docker image.
3. Data folder: `/data`. Port: `8080` for health, or empty.
4. Optional variables: `OSMINIAI_SERVER_LINK_KEY` (a private link key you choose, at least 16 characters).
5. Start it. Then turn on the private link: the Tailscale helper writes a sign-in link to `/data/home/tailnet/status.json`. Read it over SFTP, open it, and sign in to your own Tailscale account.

## Manage from your PC (no SSH needed)
1. Get a link code: the key is in `/data/home/servers/node.json` (`link_key`) or the variable you set. Put `osmlink1.<address>.<key>` in a file, where address is base64url of `http://<container Tailscale IP>:7429`.
2. `osminiai servers add --name altare --code-file <file> --kind altare`
3. `osminiai servers control --on altare status`, `logs`, `restart` (restart needs `osminiai servers allow-control on` inside the container; it is off by default).
4. Move files with `osminiai servers send`, `pull`, `sync`; back up with `osminiai servers backup --from altare`.

## Not tested yet
No Altare account was created and nothing was deployed to Altare. The image was built and tested on GitHub runners only.
