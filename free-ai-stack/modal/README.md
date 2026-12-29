# Modal cloud GPU burst

Optional, for non-private work only. Modal requires a [valid payment method to use a GPU](https://modal.com/docs/guide/gpu). Starter costs $0 with $30/month compute credits. Extra usage is billed per second, including loading and about 120 seconds after chat or 60 seconds after 3D work. [Check current prices](https://modal.com/pricing). Get explicit permission before installing, deploying or testing. Picture-to-3D is not connected to agents yet.

| File | What it does | GPU |
| --- | --- | --- |
| `modal_3d_trellis.py` | Image-to-3D: one image in, a textured `.glb` mesh out, using Microsoft TRELLIS.2-4B (MIT license) | L40S (48 GB) |
| `modal_llm_burst.py` | Optional OpenAI-compatible chat endpoint (`/v1`) served by vLLM, for bigger open models than the local 8 GB card can run | L40S (48 GB) |

Both endpoints require `Authorization: Bearer <API_TOKEN>`. The token lives in a Modal Secret named `free-stack-auth`, never in these files.

## Setup

```bash
pip install modal
modal setup
```

1. In the Modal dashboard, open **Secrets** and create a secret named `free-stack-auth`.
2. Add one key, `API_TOKEN`, with a long random string you make up. Keep a copy in your password manager.
3. Deploy what you want:

```bash
modal deploy modal_3d_trellis.py
modal deploy modal_llm_burst.py
```

4. Copy the printed URLs into your local `.env`: `MODAL_3D_URL` for the 3D endpoint, and `MODAL_LLM_BASE_URL` (the LLM URL plus `/v1`). Put the same `API_TOKEN` value in `MODAL_LLM_API_KEY`.

The first deploy of the 3D endpoint builds TRELLIS.2's CUDA extensions and can take a long time. Later deploys reuse the cached build.

## Test the 3D endpoint

Linux or macOS:

```bash
base64 -w0 sample.png > sample.b64
curl -X POST "$MODAL_3D_URL" \
  -H "Authorization: Bearer $API_TOKEN" \
  -H "Content-Type: application/json" \
  -d "{\"image_base64\": \"$(cat sample.b64)\", \"resolution\": 1024}" \
  --output model.glb
```

Windows PowerShell:

```powershell
$b64 = [Convert]::ToBase64String([IO.File]::ReadAllBytes("sample.png"))
$body = @{ image_base64 = $b64; resolution = 1024 } | ConvertTo-Json
Invoke-WebRequest -Uri $env:MODAL_3D_URL -Method Post -OutFile model.glb `
  -Headers @{ Authorization = "Bearer $env:API_TOKEN" } `
  -ContentType "application/json" -Body $body
```

Open `model.glb` in Blender, Windows 3D Viewer, or OSminiAI's headless Blender adapter.

Options in the JSON body: `resolution` (512, 1024 or 1536), `seed`, `decimation_target` (default 200000 triangles), `texture_size` (default 2048).

## TRELLIS.2 Turbo

TRELLIS.2 Turbo (from Voyager, released December 2026) is a faster set of TRELLIS.2 weights. Its speed-up is reported mainly together with Voyager's own exporter, mostly in ComfyUI workflows. To try it, change `MODEL_ID` only after checking the Turbo model card for its license and loading instructions. The default here is the official Microsoft TRELLIS.2-4B.

## Hunyuan3D 2.1

Hunyuan3D 2.1 is often preferred for realistic people and hair. It uses the Tencent Hunyuan 3D 2.1 Community License, which excludes the European Union, the United Kingdom and South Korea, including for outputs. TRELLIS.2 is MIT licensed, so it is the default. If you add Hunyuan3D 2.1, read its license first.

## Costs and limits

- You pay only while a container runs. Both apps stop shortly after the last request (`scaledown_window` of 60 s for 3D, 120 s for the LLM).
- A cold start after idle time adds model loading time, often tens of seconds to a few minutes.
- Watch usage in the Modal dashboard and stop an app with `modal app stop <app-name>` if needed.

## Privacy

Everything sent to Modal runs in Modal's cloud. Use it for non-private work only. Private images and prompts stay on your PC (local ComfyUI and Ollama).
