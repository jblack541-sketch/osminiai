# OSminiAI v1.9.21

## What's new in v1.9.21

- **Automatic tool detection.** OSminiAI now checks your computer for tools you already have installed — including Blender, ffmpeg, Node, Python, Git, ImageMagick, yt-dlp, Ollama, LM Studio, and ComfyUI — and shows them in the Catalog as already installed so you don't have to download a second copy.
- **Watch screen.** A new **Watch** view lets you see what your agents are doing right now: recent steps, tool runs, and a **Stop** button when you want to halt work. You can also request a screenshot of the desktop view with your approval.
- **Redesigned Android Mini companion (1.9.21, `versionCode` 21).** A cleaner dark home screen puts built-in agents and Team bots together with **Agents**, **Watch**, and **Tools** tabs. Chat is now full-screen with an agent switcher, a `+` menu for photos and files, inline image cards, and pending approvals pinned right above the message box. Signed with the same pinned Mini release key as 1.9.18–1.9.20.

## Know these limits up front

- **Tool detection:** Not yet tested on macOS, and a closed ComfyUI Desktop install is not detected (if ComfyUI Desktop is already open, OSminiAI detects and uses it).
- **Watch screen:** The desktop view is not a live stream — each screenshot requires your approval. Team bots and connected apps were not tested with real ones yet. **Stop** takes effect after the current step finishes. Tested on Linux and Windows only.
- **Android Mini companion:** Tested only on an Android 14 Pixel 6 emulator with a mocked model. Paid choice cards, real media, voice, and the floating bubble were not tested end to end. There is no iOS app. Private agents cannot be controlled from the phone unless you opt in on your PC with `osminiai host phone-control allow` (off by default).
- **Platform notes (carried from 1.9.20):** There is no macOS build yet (Windows x86_64, Linux x86_64, Linux ARM64, and Android Mini only). Online image and video services have only been tested against stand-ins, and online video is paid only. ComfyUI Desktop is not auto-started (auto-start covers Windows Portable and Git + venv; Linux auto-start is unit-tested only). Local chat pauses during local image or video generation on small graphics cards (12 GB VRAM or less). Catalog image and video models have not been tested on real hardware yet. Editor-format ComfyUI workflows with subgraphs, Reroute/PrimitiveNode, or muted/bypassed nodes need **Export (API)** in ComfyUI. Linux Wayland input remains experimental. Android Mini does not include the desktop AI setup screens.

> **Upgrading Mini from 1.9.17 or older?** Uninstall the old Mini app once, install 1.9.21, then scan the pairing code again. (If you already installed Mini 1.9.18, 1.9.19, or 1.9.20, 1.9.21 updates in place normally.)
