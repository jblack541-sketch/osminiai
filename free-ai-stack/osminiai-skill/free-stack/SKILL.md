---
name: free-stack
description: Choose local or free online AI, notebooks or a cloud server. Keep private and adult work local. Rented graphics cards require separate owner approval per job.
---

# Free Stack routing

## Use OSminiAI first

**Use OSminiAI's built-in features whenever they can do the job.** OSminiAI's browser, workspace, snapshots, skills, portable tools and Team features are designed to work together. Check what OSminiAI offers before reaching for a separate tool. See [the list of OSminiAI features](https://osminiai.org/agents.md#use-osminiai-first) for web page pictures and controls, other browser work, picture checks, restore points, repeated jobs, portable tools, troubleshooting, Team updates, saving and sending files, and choosing an AI model.

- **Logged-in websites:** Use OSminiAI for websites that need a sign-in too. **Keep logins** remembers website sign-ins. It is off by default and needs the owner's agreement. During setup, offer to turn it on instead of using a separate browser. Turn it on with `osminiai host keep-login <session>` or **Keep logins** in **Host settings**. The owner signs in once per site inside OSminiAI's private browser profile for that session (a website may ask again later). Anyone using that session can act as the signed-in user. To remove the saved logins and turn this off, with the owner's OK, use **Forget logins** in **Host settings** or `osminiai host forget-logins <session>`.
- **When to use another tool:** When OSminiAI cannot do a job, use another tool and explain why. **Known problem on Linux ARM64 (1.9.16):** this download does not include OSminiAI's own browser or the VROOOM renderer. If Chromium or another compatible browser is already installed on the computer, OSminiAI uses that browser, so keep using OSminiAI's browser commands. Without VROOOM, the browser draws 3D graphics itself. Only if no compatible browser is available should you use another tool for browser work, and explain why. Keep following the existing safety, privacy, approval and cost rules.

Use this skill when a task needs an AI model, an image, a 3D model, or a batch job, and the free-stack router or providers are set up.

## Lanes

| Lane | Route / address | Use for | Never use for |
| --- | --- | --- | --- |
| Reasoning and coding | Router model `reasoning` (Google AI Studio, NVIDIA NIM, OpenRouter `:free`, Groq) | Planning, coding, analysis, long reasoning | Private, personal or adult content |
| Fast answers | Router model `fast` | Short questions, summaries, quick rewrites | Private, personal or adult content |
| Rented graphics card | Owner approves one job at a time in OSminiAI > Free AI Stack > Cloud GPU jobs | Picture to 3D (`.glb`) or chat | Automatic agent requests |
| Batch notebooks | Kaggle / Colab notebooks run by the user | Manual batch runs and model tests | Servers, tunnels, private or adult content |
| Always-on CPU box | Router on the cloud box, reached by SSH tunnel | 24/7 routing of cloud lanes, background tools | Anything private |
| Local private lane | Router model `local-private` (Ollama `http://127.0.0.1:11434`); ComfyUI `http://127.0.0.1:8188` | Everything private, personal or adult; offline work | Nothing leaves this PC |

The router is OpenAI-compatible at `http://127.0.0.1:4000/v1`. The API key is `LITELLM_MASTER_KEY` from the local `.env`.

## Routing rules

1. **Decide privacy first.** If the request is private, personal, adult, or the user says to keep it local, use only `local-private` for text and local ComfyUI for images. Do not send it to any cloud lane, even if the local model is slower or offline. If the local service is down, say so and ask; do not fall back to the cloud.
2. If the user does not say, and the content looks personal or adult, treat it as private.
3. Non-private reasoning, coding or planning: use `reasoning`. The router falls back across free providers when one is rate-limited.
4. Non-private short tasks: use `fast`.
5. Picture-to-3D is not connected to agents yet. For optional manual use with non-private images, see `free-ai-stack/modal/README.md`.
6. The switchboard has no Modal route or fallback. Before any Modal step, explain that a GPU [requires a valid payment method](https://modal.com/docs/guide/gpu) and usage above credit is billed per second. Check https://modal.com/pricing and get explicit permission. Never approve a job for the owner.
7. Large batches or model experiments: suggest the Kaggle or Colab batch templates. Remind the user these are batch-only, with no tunnels or servers.
8. OpenCode Zen free models work inside the OpenCode client, not through the router.

## Secret handling

- Read keys only from the local `.env` or from environment variables. Never print, log, repeat, or write keys into files that may be shared.
- Never ask the user to paste a key into chat. Ask them to add it to `.env` under the variable name.
- Do not upload `.env`.

## Checks

```bash
# Router model groups
curl -s http://127.0.0.1:4000/v1/models -H "Authorization: Bearer $LITELLM_MASTER_KEY"
# Local Ollama
curl -s http://127.0.0.1:11434/api/tags
# Local ComfyUI
curl -s http://127.0.0.1:8188/system_stats
```

## Example call

```bash
curl -s http://127.0.0.1:4000/v1/chat/completions \
  -H "Authorization: Bearer $LITELLM_MASTER_KEY" \
  -H "Content-Type: application/json" \
  -d '{"model":"reasoning","messages":[{"role":"user","content":"Plan a small 3D prop pipeline."}]}'
```
