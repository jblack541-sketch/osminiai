---
name: free-stack
description: Route tasks across the five free AI lanes (free reasoning APIs, Modal GPU burst, Kaggle/Colab batch notebooks, always-on CPU box, and the local private lane) while keeping private and adult work strictly on the local PC.
---

# Free Stack routing

Use this skill when a task needs an AI model, an image, a 3D model, or a batch job, and the free-stack router or providers are set up.

## Lanes

| Lane | Route / address | Use for | Never use for |
| --- | --- | --- | --- |
| Reasoning and coding | Router model `reasoning` (Google AI Studio, NVIDIA NIM, OpenRouter `:free`, Groq) | Planning, coding, analysis, long reasoning | Private, personal or adult content |
| Fast answers | Router model `fast` | Short questions, summaries, quick rewrites | Private, personal or adult content |
| Cloud GPU burst | Modal endpoints; router model `cloud-burst` for the LLM | Image-to-3D (`.glb`), larger open LLMs | Private images or prompts |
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
6. Before any Modal step, explain that a GPU [requires a valid payment method](https://modal.com/docs/guide/gpu), Starter includes $30/month compute credits and extra usage is billed per second. Check https://modal.com/pricing and get explicit permission. For non-private chat, `cloud-burst` tries free cloud AI if Modal is unavailable.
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
