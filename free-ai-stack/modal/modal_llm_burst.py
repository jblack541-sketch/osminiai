"""
Optional private LLM burst endpoint on Modal (OSminiAI Free AI Stack).

Serves an open-weight chat model with vLLM behind an OpenAI-compatible API (/v1/chat/completions).
Protected by the bearer token in the Modal Secret "free-stack-auth" (key API_TOKEN).
Scales to zero when idle, so it only uses credits while it is working or cooling down.

Setup:
    pip install modal
    modal setup
    # Same Secret as the 3D endpoint: "free-stack-auth" with key API_TOKEN.
    modal deploy modal_llm_burst.py

Use it (the deploy output prints the base URL; add /v1):
    curl "$MODAL_LLM_BASE_URL/chat/completions" \
      -H "Authorization: Bearer $API_TOKEN" \
      -H "Content-Type: application/json" \
      -d '{"model": "burst-model", "messages": [{"role": "user", "content": "Hello"}]}'

The router reaches it as the model group "cloud-burst" once MODAL_LLM_BASE_URL and
MODAL_LLM_API_KEY are set in .env.

Privacy: requests go to Modal's cloud. Do not send private prompts here.
"""

import os
import subprocess

import modal

APP_NAME = "free-stack-llm-burst"

# Change these two together. Pick an open model that fits the GPU and whose license you accept.
# If the model is gated on Hugging Face, add a Secret named "huggingface-secret" (key HF_TOKEN)
# to the secrets list below.
BURST_MODEL_ID = "openai/gpt-oss-20b"
SERVED_NAME = "burst-model"
GPU = "L40S"
VLLM_PORT = 8000
CACHE_DIR = "/cache"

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
    secrets=[modal.Secret.from_name("free-stack-auth")],
    volumes={CACHE_DIR: hf_cache, "/root/.cache/vllm": vllm_cache},
    scaledown_window=120,  # stop about two minutes after the last request (scales to zero)
    timeout=60 * 60,  # longest a single request may run
    max_containers=1,
)
@modal.concurrent(max_inputs=32)
@modal.web_server(VLLM_PORT, startup_timeout=15 * 60)  # first start downloads the weights
def serve():
    token = os.environ.get("API_TOKEN", "")
    if not token:
        raise RuntimeError("API_TOKEN is missing from the Modal Secret 'free-stack-auth'")
    cmd = [
        "vllm", "serve", BURST_MODEL_ID,
        "--served-model-name", SERVED_NAME,
        "--host", "0.0.0.0",
        "--port", str(VLLM_PORT),
        "--api-key", token,
        "--max-model-len", "16384",
    ]
    subprocess.Popen(cmd)
