# Altare container (OSminiAI)

Altare can run a Docker image as a **Docker App**. This image holds OSminiAI, the bundled browser, VROOOM, the Tailscale helper and the Python environment for the switchboard.

## Image
The image is published to GitHub Container Registry by the `publish-altare-image` workflow, only for a release tag or when started by hand:

`ghcr.io/jblack541-sketch/osminiai-altare:latest` (or a version tag such as `:v1.9.18`)

`:latest` is moved only by a release tag. A test image `ghcr.io/jblack541-sketch/osminiai-altare:1.9.18-test` (linux/amd64) is built from the `wip/publish-test` branch. A new GitHub package is private until its owner makes it public, and Altare can pull a private image only with a registry login.

## What Altare's docs say (checked Dec 30, 2026)
- Docker Apps run images for **linux/amd64**. A multi-platform image uses its amd64 build. The Docker Apps page says Docker Apps are available on all plans.
- Always Free limits, confirmed in the Altare console on Dec 30, 2026: 4 GiB RAM, 125% CPU, 15 GiB disk, 1 app. (The docs plans page says 6 GB memory and 10 GB disk; the console figures are the ones to plan with.)
- **Hosting is locked until the owner verifies a phone** (Altare Android app, or iPhone/iPad at https://console.altare.gg/verify-phone) **or makes a purchase**.
- **Starting apps also needs a linked Matador account.**
- The app needs enough disk for the unpacked image, with room to unpack a new one.
- Set **Data folder** to `/data`. Only that folder is kept when the image is deployed again.
- **Port**: leave empty for workers, or set it to the health port. If a port is set, Altare gives the app a public HTTPS address. Our image answers only `/health` there, never the dashboard.
- The image starts as root only long enough to make `/data` writable, then runs as the non-root user `osminiai`. Set `OSMINIAI_RUN_AS_ROOT=1` only if that fails.
- Mounting file systems, changing the network or using devices does not work, so Tailscale runs in userspace (no TUN device).
- SFTP is available for apps not deployed from GitHub.
- Terms (updated Dec 12, 2026) ban "public proxies or VPNs, or tools designed to hide abuse or evade bans". Our Tailscale use is a private link between the owner's own devices only: it is not an exit node, not a subnet router, and forwards nothing for anyone else. It is still a VPN-type technology, so if Altare reads the rule broadly there is some doubt. Ask Altare support before relying on it.

## Deploy (owner does this; nothing is deployed without the owner's OK)
1. Altare console > Apps > New app > Docker image: `ghcr.io/jblack541-sketch/osminiai-altare:latest`.
2. Data folder: `/data`. Port: `8080` for health, or empty.
3. Optional variables:
   - `OSMINIAI_ALLOW_CONTROL=on` lets your PC restart the container's services over the private link. Off by default.
   - `OSMINIAI_TAILNET=off` turns off the private Tailscale link (on by default).
   - `OSMINIAI_SERVER_LINK_KEY`: a private link key you choose, at least 16 characters.
4. Start it.

## Connect your PC (no SSH needed)
1. Open the app's **Data** folder (SFTP or the Altare file view) and open `TAILSCALE-SIGN-IN.txt`. It shows the Tailscale sign-in link. Open that link and sign in to your own Tailscale account.
2. Open `LINK-CODE.txt` in the same folder. After sign-in it holds a ready link code. Copy the whole line.
3. On your PC, open the dashboard **Servers and your computers** panel, type a name such as `altare`, paste the code and press **Connect**. Or run `osminiai servers add --name altare --code-file <file> --kind altare`.
4. `osminiai servers control --on altare status`, `logs`, `restart`. Restart works only if remote control was allowed.
5. Move files with `osminiai servers send`, `pull`, `sync`; back up with `osminiai servers backup --from altare`.

The link code and the sign-in link are private to you. They are saved only in `/data/LINK-CODE.txt` and `/data/TAILSCALE-SIGN-IN.txt`, and are never written to the app logs or `/health`. Those two files are readable by any user that can read the app's data folder (mode 0644), so Altare's file view or SFTP can open them even if it reads files as a different user than the container. The other secrets, such as the link key in `/data/home` and the switchboard password in `.env`, stay readable only by the container user. Anyone who can open your Altare app's files can read the pairing files, so keep your Altare account private.

## Not tested yet
No Altare account was created and nothing was deployed to Altare. The image was built and tested on GitHub runners only. The ready link code was tested with a simulated Tailscale status, not a real Tailscale sign-in.
