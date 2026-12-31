# OSminiAI v1.9.25

## What's new in v1.9.25

- OSminiAI now notices when a bot's Team connection drops. After 10 minutes or 5 failed tries in a row, it warns in plain words and exits with code 5, and `--json` output includes a `health` section.
- `osminiai team doctor` checks the Team connection, and `osminiai team doctor --fix` can turn the bundled tailnet helper back on if it stopped.
- When a post gets through again, waiting posts in the outbox are sent automatically.
- Bots send a heartbeat, and each bot card on the host shows **Last seen** or **Stale**.
- The desktop layout fix and its checks from 1.9.24 are included.
- Android Mini is now version 1.9.25 (version code 25).

## Know these limits up front

- **Team connection check:** The tailnet helper repair (`team doctor --fix`) has not been tested on a real Windows machine with the helper stopped. The Last seen / Stale badges were checked in a hidden browser, not in the desktop window on screen.

## Know these limits up front

- **Tool detection:** Not yet tested on macOS, and a closed ComfyUI Desktop install is not detected (if ComfyUI Desktop is already open, OSminiAI detects and uses it).
- **Watch screen:** The desktop view is not a live stream — each screenshot requires your approval. Team bots and connected apps were not tested with real ones yet. **Stop** takes effect after the current step finishes. Tested on Linux and Windows only.
- **Android Mini companion:** Tested only on an Android 14 Pixel 6 emulator with a mocked model. Paid choice cards, real media, voice, and the floating bubble were not tested end to end. There is no iOS app. Private agents cannot be controlled from the phone unless you opt in on your PC with `osminiai host phone-control allow` (off by default).
- **Platform notes (carried from 1.9.20):** There is no macOS build yet (Windows x86_64, Linux x86_64, Linux ARM64, and Android Mini only). Online image and video services have only been tested against stand-ins, and online video is paid only. ComfyUI Desktop is not auto-started (auto-start covers Windows Portable and Git + venv; Linux auto-start is unit-tested only). Local chat pauses during local image or video generation on small graphics cards (12 GB VRAM or less). Catalog image and video models have not been tested on real hardware yet. Editor-format ComfyUI workflows with subgraphs, Reroute/PrimitiveNode, or muted/bypassed nodes need **Export (API)** in ComfyUI. Linux Wayland input remains experimental. Android Mini does not include the desktop AI setup screens.

> **Upgrading Mini from 1.9.17 or older?** Uninstall the old Mini app once, install 1.9.25, then scan the pairing code again. Mini 1.9.18 through 1.9.24 can update in place.
