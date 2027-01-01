# OSminiAI v1.9.26

## What's new in v1.9.26

- New **Auto Agent**: give it a job and it uses free AI models to do it, switching models automatically when one hits a limit and carrying the work over so nothing is lost. Paid models stay off unless you turn them on. Add one free key (OpenRouter, Gemini or Groq) for the smoothest ride.
- The Auto Agent does its work through OSminiAI's own tools: workspaces, undo snapshots, skills, the headless browser and Blender adapters, and the Activity feed.
- Open the **Auto Agent** tab in the desktop app, or use `osminiai agent run "..."` from the command line (`osminiai agent status`, `resume`, `providers`, `export`).
- With no keys at all, a new user gets Kilo Gateway. Adding one free key makes switching sturdier.
- The Team connection check from 1.9.25 is included.
- Android Mini is now version 1.9.26 (version code 26).

## Know these limits up front

- **Auto Agent:** Not yet tested running inside the Windows desktop app before release (checked during install). Free providers that need keys (Munito, DL.new, Gemini, Cloudflare, Requesty, Groq, Vaaya) were not tested live with real keys. With zero keys only Kilo Gateway is available online.

## Know these limits up front

- **Tool detection:** Not yet tested on macOS, and a closed ComfyUI Desktop install is not detected (if ComfyUI Desktop is already open, OSminiAI detects and uses it).
- **Watch screen:** The desktop view is not a live stream — each screenshot requires your approval. Team bots and connected apps were not tested with real ones yet. **Stop** takes effect after the current step finishes. Tested on Linux and Windows only.
- **Android Mini companion:** Tested only on an Android 14 Pixel 6 emulator with a mocked model. Paid choice cards, real media, voice, and the floating bubble were not tested end to end. There is no iOS app. Private agents cannot be controlled from the phone unless you opt in on your PC with `osminiai host phone-control allow` (off by default).
- **Platform notes (carried from 1.9.20):** There is no macOS build yet (Windows x86_64, Linux x86_64, Linux ARM64, and Android Mini only). Online image and video services have only been tested against stand-ins, and online video is paid only. ComfyUI Desktop is not auto-started (auto-start covers Windows Portable and Git + venv; Linux auto-start is unit-tested only). Local chat pauses during local image or video generation on small graphics cards (12 GB VRAM or less). Catalog image and video models have not been tested on real hardware yet. Editor-format ComfyUI workflows with subgraphs, Reroute/PrimitiveNode, or muted/bypassed nodes need **Export (API)** in ComfyUI. Linux Wayland input remains experimental. Android Mini does not include the desktop AI setup screens.

> **Upgrading Mini from 1.9.17 or older?** Uninstall the old Mini app once, install 1.9.26, then scan the pairing code again. Mini 1.9.18 through 1.9.25 can update in place.
