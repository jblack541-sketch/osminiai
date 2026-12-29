"""
On-demand big-model chat on Modal (OSminiAI Free AI Stack).

Runs ONE chat request on a cloud GPU and then exits. Nothing stays deployed, and there is
no public web address, so nothing outside this computer can wake the GPU.

This file is started only by OSminiAI's "Cloud GPU jobs" panel, after the owner clicks
Approve. Do not deploy it with "modal deploy".

    modal run modal_llm_job.py --request request.json --out reply.json

request.json: {"messages": [{"role": "user", "content": "..."}], "max_tokens": 512}
reply.json:   {"model": "...", "reply": "...", "usage": {...}}

Privacy: the prompt goes to Modal's cloud. Private or 18+ jobs are the owner's choice; the approval shows a warning first.
"""

import json

import modal

APP_NAME = "osminiai-job-chat"
BURST_MODEL_ID = "openai/gpt-oss-20b"
GPU = "L40S"
CACHE_DIR = "/cache"
JOB_TIMEOUT_SECONDS = 15 * 60  # hard limit for the GPU function, including model loading

app = modal.App(APP_NAME)

hf_cache = modal.Volume.from_name("free-stack-hf-cache", create_if_missing=True)
vllm_cache = modal.Volume.from_name("free-stack-vllm-cache", create_if_missing=True)

vllm_image = (
    modal.Image.from_registry("nvidia/cuda:12.8.1-devel-ubuntu22.04", add_python="3.12")
    .entrypoint([])
    .uv_pip_install("vllm", "huggingface_hub[hf_transfer]")
    .env({"HF_HOME": CACHE_DIR, "HF_HUB_ENABLE_HF_TRANSFER": "1"})
)


@app.function(
    image=vllm_image,
    gpu=GPU,
    volumes={CACHE_DIR: hf_cache, "/root/.cache/vllm": vllm_cache},
    timeout=JOB_TIMEOUT_SECONDS,
    retries=0,  # never restart automatically after a failure
    max_containers=1,  # one GPU at most
)
def chat(request: dict) -> dict:
    from vllm import LLM, SamplingParams

    messages = request.get("messages") or []
    if not messages:
        raise ValueError("messages is required")
    max_tokens = int(request.get("max_tokens", 512))
    max_tokens = max(1, min(max_tokens, 4096))

    llm = LLM(model=BURST_MODEL_ID, max_model_len=16384)
    outputs = llm.chat(
        [messages],
        SamplingParams(max_tokens=max_tokens, temperature=float(request.get("temperature", 0.7))),
    )
    out = outputs[0]
    hf_cache.commit()
    return {
        "model": BURST_MODEL_ID,
        "reply": out.outputs[0].text,
        "finish_reason": out.outputs[0].finish_reason,
        "usage": {
            "prompt_tokens": len(out.prompt_token_ids or []),
            "completion_tokens": len(out.outputs[0].token_ids or []),
        },
    }


@app.local_entrypoint()
def main(request: str, out: str):
    with open(request, encoding="utf-8") as fh:
        payload = json.load(fh)
    result = chat.remote(payload)
    with open(out, "w", encoding="utf-8") as fh:
        json.dump(result, fh, ensure_ascii=False, indent=2)
    print("OSMINIAI_JOB_DONE chat")
