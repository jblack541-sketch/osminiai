# OSminiAI v1.9.22

## What's new in v1.9.22

- **Live progress in Activity and Watch.** Built-in agents and external Team bots now report progress to the Activity feed and Watch screen as they work. When Team wakes a bot, its run shows **Working** right away. The sidebar Activity tab and the Watch Details log refresh automatically without flickering.
- **Windows desktop repair and startup.** If a repair stops halfway through, OSminiAI tries again the next time you open it. Starting the command-line program as `OSminiAI-Desktop.exe` with no arguments no longer opens a black command window.
- **Watch on a fresh install.** Watch now sets up the default agent automatically, so you can see it without visiting Agents first.
- **Clearer Windows diagnostics.** On Windows, `osminiai doctor` no longer reports Linux-only `.so` files as missing.
- **Android Mini companion 1.9.22 (`versionCode` 22).** Signed with the same release key as the previous version.

## Know these limits up front

- **Tool detection:** Not yet tested on macOS, and a closed ComfyUI Desktop install is not detected (if ComfyUI Desktop is already open, OSminiAI detects and uses it).
- **Watch screen:** The desktop view is not a live stream — each screenshot requires your approval. Team bots and connected apps were not tested with real ones yet. **Stop** takes effect after the current step finishes. Tested on Linux and Windows only.
- **Android Mini companion:** Tested only on an Android 14 Pixel 6 emulator with a mocked model. Paid choice cards, real media, voice, and the floating bubble were not tested end to end. There is no iOS app. Private agents cannot be controlled from the phone unless you opt in on your PC with `osminiai host phone-control allow` (off by default).
- **Platform notes (carried from 1.9.20):** There is no macOS build yet (Windows x86_64, Linux x86_64, Linux ARM64, and Android Mini only). Online image and video services have only been tested against stand-ins, and online video is paid only. ComfyUI Desktop is not auto-started (auto-start covers Windows Portable and Git + venv; Linux auto-start is unit-tested only). Local chat pauses during local image or video generation on small graphics cards (12 GB VRAM or less). Catalog image and video models have not been tested on real hardware yet. Editor-format ComfyUI workflows with subgraphs, Reroute/PrimitiveNode, or muted/bypassed nodes need **Export (API)** in ComfyUI. Linux Wayland input remains experimental. Android Mini does not include the desktop AI setup screens.

> **Upgrading Mini from 1.9.17 or older?** Uninstall the old Mini app once, install 1.9.22, then scan the pairing code again. Mini 1.9.18 through 1.9.21 can update in place.
