"""
On-demand picture-to-3D on Modal with ComfyUI's built-in Pixal3D workflow (OSminiAI Free AI Stack).

Turns ONE picture into a textured .glb file on a cloud GPU, then exits. Nothing stays deployed
and there is no public web address, so nothing outside this computer can wake the GPU.

ComfyUI (GPL-3.0) runs as a separate program inside the Modal container. None of its code is
copied into OSminiAI. The workflow is Comfy-Org's template
"Pixal3D & TRELLIS.2: Image to Model" with the switch left on Pixal3D, converted to API format
(pixal3d/pixal3d_api.json). The TRELLIS.2 main model is not downloaded. The template's MoGe camera step is
replaced by Pixal3D's own default field of view (49.13 degrees), because Microsoft licenses the MoGe
weights as CC BY-NC-SA 4.0 (non-commercial), even though Comfy-Org/MoGe labels them MIT.

Model files (all public, no Hugging Face account or token needed):
  Comfy-Org/Pixal3D  diffusion_models/pixal3d_int8_convrot.safetensors   MIT (TencentARC/Pixal3D)
  Comfy-Org/Pixal3D  vae/trellis_2_shape_vae_bf16.safetensors            MIT
  Comfy-Org/Pixal3D  vae/trellis_2_texture_vae_bf16.safetensors          MIT
  Comfy-Org/Pixal3D  clip_vision/dino_v3_L_naf_fp32.safetensors          DINOv3 License (Meta) + Apache-2.0 (NAF)
  Comfy-Org/BiRefNet background_removal/birefnet.safetensors             MIT
See LICENSES-3D.md. The DINOv3 part is not MIT.

Started only by OSminiAI's "Cloud GPU jobs" panel after the owner clicks Approve.
Do not deploy it with "modal deploy".

    modal run modal_3d_pixal3d.py --image picture.png --out model.glb
"""

import os
import subprocess
import time

import modal

APP_NAME = "osminiai-job-3d"
GPU = "L40S"
COMFY_TAG = "v0.50.0"
COMFY_COMMIT = "908b255d84823bcd8449ce149bdd1ef3706a6490"
COMFY_DIR = "/opt/ComfyUI"
BAKED_DIR = "/baked-models"  # model files saved while the container image is built (CPU)
CACHE_DIR = "/cache"  # volume: keeps a copy so later jobs do not download again
JOB_TIMEOUT_SECONDS = 20 * 60

MODEL_FILES = [
    ("Comfy-Org/Pixal3D", "diffusion_models/pixal3d_int8_convrot.safetensors"),
    ("Comfy-Org/Pixal3D", "vae/trellis_2_shape_vae_bf16.safetensors"),
    ("Comfy-Org/Pixal3D", "vae/trellis_2_texture_vae_bf16.safetensors"),
    ("Comfy-Org/Pixal3D", "clip_vision/dino_v3_L_naf_fp32.safetensors"),
    ("Comfy-Org/BiRefNet", "background_removal/birefnet.safetensors"),
]

app = modal.App(APP_NAME)
model_cache = modal.Volume.from_name("osminiai-pixal3d-models", create_if_missing=True)

HERE = os.path.dirname(os.path.abspath(__file__))


def _download_models():
    """Runs while the image is built (CPU only). Public files, no token."""
    from huggingface_hub import hf_hub_download

    for repo, name in MODEL_FILES:
        hf_hub_download(repo_id=repo, filename=name, local_dir=BAKED_DIR)


image = (
    modal.Image.debian_slim(python_version="3.12")
    .apt_install("git", "libgl1", "libglib2.0-0")
    .pip_install("torch", "torchvision", index_url="https://download.pytorch.org/whl/cu128")
    .pip_install("huggingface_hub", "requests")
    .run_commands(
        f"git clone --depth 1 --branch {COMFY_TAG} https://github.com/comfyanonymous/ComfyUI.git {COMFY_DIR}",
        f'test "$(git -C {COMFY_DIR} rev-parse HEAD)" = "{COMFY_COMMIT}"',
        f"pip install -r {COMFY_DIR}/requirements.txt",
    )
    .run_commands("mkdir -p " + BAKED_DIR)
    .run_function(_download_models)  # CPU build step: caches the public model files in the image layer
    .add_local_file(os.path.join(HERE, "pixal3d", "pixal3d_api.json"), "/opt/pixal3d_api.json", copy=True)
)


def _link_models():
    import shutil

    from huggingface_hub import hf_hub_download

    for repo, name in MODEL_FILES:
        cached = os.path.join(CACHE_DIR, name)
        baked = os.path.join(BAKED_DIR, name)
        if not os.path.exists(cached):
            os.makedirs(os.path.dirname(cached), exist_ok=True)
            if os.path.exists(baked):
                shutil.copyfile(baked, cached)
            else:
                # Public file, no token. Only if neither copy exists.
                hf_hub_download(repo_id=repo, filename=name, local_dir=CACHE_DIR)
        dst = os.path.join(COMFY_DIR, "models", name)
        os.makedirs(os.path.dirname(dst), exist_ok=True)
        if os.path.lexists(dst):
            os.remove(dst)
        try:
            os.symlink(cached, dst)
        except OSError:
            shutil.copyfile(cached, dst)


def _has_transparency(data: bytes) -> bool:
    import io

    from PIL import Image

    img = Image.open(io.BytesIO(data))
    if img.mode in ("RGBA", "LA") or (img.mode == "P" and "transparency" in img.info):
        alpha = img.convert("RGBA").getchannel("A")
        return alpha.getextrema()[0] < 250
    return False


@app.function(
    image=image,
    gpu=GPU,
    volumes={CACHE_DIR: model_cache},
    timeout=JOB_TIMEOUT_SECONDS,
    retries=0,  # never restart automatically after a failure
    max_containers=1,  # one GPU at most
    scaledown_window=2,  # stop the container as soon as the job ends
)
def picture_to_3d(picture: bytes, seed: int = 42) -> bytes:
    import glob
    import json

    import requests

    _link_models()
    model_cache.commit()

    input_dir = os.path.join(COMFY_DIR, "input")
    os.makedirs(input_dir, exist_ok=True)
    name = "osminiai_input.png"
    with open(os.path.join(input_dir, name), "wb") as fh:
        fh.write(picture)

    with open("/opt/pixal3d_api.json", encoding="utf-8") as fh:
        prompt = json.load(fh)
    prompt["122"]["inputs"]["image"] = name
    # Transparent PNGs already carry their background mask; opaque pictures use BiRefNet.
    prompt["248"]["inputs"]["switch"] = not _has_transparency(picture)
    prompt["316"]["inputs"]["value"] = False  # Pixal3D, never the TRELLIS.2 main model
    for node in prompt.values():
        if node["class_type"] == "KSampler":
            node["inputs"]["seed"] = int(seed)

    server = subprocess.Popen(
        [
            "python", "main.py", "--listen", "127.0.0.1", "--port", "8188",
            "--disable-all-custom-nodes",
        ],
        cwd=COMFY_DIR,
    )
    try:
        base = "http://127.0.0.1:8188"
        deadline = time.time() + 180
        while True:
            try:
                requests.get(base + "/system_stats", timeout=5)
                break
            except requests.RequestException:
                if time.time() > deadline or server.poll() is not None:
                    raise RuntimeError("ComfyUI did not start")
                time.sleep(1)
        res = requests.post(base + "/prompt", json={"prompt": prompt}, timeout=30)
        if res.status_code != 200:
            raise RuntimeError("ComfyUI rejected the workflow: " + res.text[:2000])
        prompt_id = res.json()["prompt_id"]
        while True:
            time.sleep(2)
            hist = requests.get(base + f"/history/{prompt_id}", timeout=30).json()
            if prompt_id in hist:
                status = hist[prompt_id].get("status", {})
                if status.get("status_str") == "error":
                    raise RuntimeError("ComfyUI workflow failed: " + json.dumps(status)[:2000])
                if status.get("completed") or hist[prompt_id].get("outputs"):
                    break
            if server.poll() is not None:
                raise RuntimeError("ComfyUI stopped during the job")
        files = sorted(
            glob.glob(os.path.join(COMFY_DIR, "output", "osminiai-modal", "*.glb")),
            key=os.path.getmtime,
        )
        if not files:
            raise RuntimeError("ComfyUI finished but wrote no .glb file")
        with open(files[-1], "rb") as fh:
            data = fh.read()
        if data[:4] != b"glTF":
            raise RuntimeError("Output file is not a GLB")
        return data
    finally:
        server.terminate()
        try:
            server.wait(timeout=20)
        except subprocess.TimeoutExpired:
            server.kill()


def _check_setup() -> dict:
    """CPU only: model files present, ComfyUI starts, workflow passes validation."""
    import json
    import urllib.request

    _link_models()
    files = {}
    for _, name in MODEL_FILES:
        p = os.path.join(COMFY_DIR, "models", name)
        files[name] = os.path.getsize(p) if os.path.exists(p) else 0
    with open("/opt/pixal3d_api.json", encoding="utf-8") as fh:
        prompt = json.load(fh)
    prompt["316"]["inputs"]["value"] = False
    # A tiny opaque PNG as the input picture.
    import struct, zlib

    def chunk(t, d):
        return struct.pack(">I", len(d)) + t + d + struct.pack(">I", zlib.crc32(t + d) & 0xFFFFFFFF)

    w = h = 64
    raw = b"".join(b"\x00" + b"\xc0\x80\x40" * w for _ in range(h))
    png = (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0))
           + chunk(b"IDAT", zlib.compress(raw)) + chunk(b"IEND", b""))
    os.makedirs(os.path.join(COMFY_DIR, "input"), exist_ok=True)
    with open(os.path.join(COMFY_DIR, "input", "osminiai_input.png"), "wb") as fh:
        fh.write(png)
    prompt["122"]["inputs"]["image"] = "osminiai_input.png"

    server = subprocess.Popen(
        ["python", "main.py", "--cpu", "--listen", "127.0.0.1", "--port", "8188", "--disable-all-custom-nodes"],
        cwd=COMFY_DIR,
    )
    try:
        base = "http://127.0.0.1:8188"
        deadline = time.time() + 240
        while True:
            try:
                urllib.request.urlopen(base + "/system_stats", timeout=5)
                break
            except Exception:
                if time.time() > deadline or server.poll() is not None:
                    raise RuntimeError("ComfyUI did not start")
                time.sleep(1)
        info = json.load(urllib.request.urlopen(base + "/object_info", timeout=60))
        missing_nodes = sorted({n["class_type"] for n in prompt.values()} - set(info))
        req = urllib.request.Request(
            base + "/prompt", data=json.dumps({"prompt": prompt}).encode(),
            headers={"Content-Type": "application/json"},
        )
        try:
            res = json.load(urllib.request.urlopen(req, timeout=60))
            accepted, errors = True, res.get("node_errors")
            pid = res.get("prompt_id")
            # Do not run the workflow on CPU: remove it from the queue and interrupt.
            urllib.request.urlopen(urllib.request.Request(
                base + "/queue", data=json.dumps({"delete": [pid]}).encode(),
                headers={"Content-Type": "application/json"}), timeout=30)
            urllib.request.urlopen(urllib.request.Request(base + "/interrupt", data=b"", method="POST"), timeout=30)
        except urllib.error.HTTPError as e:
            accepted, errors = False, json.loads(e.read().decode())
    finally:
        server.terminate()
        try:
            server.wait(timeout=20)
        except subprocess.TimeoutExpired:
            server.kill()
    import subprocess as sp
    commit = sp.check_output(["git", "-C", COMFY_DIR, "rev-parse", "HEAD"], text=True).strip()
    return {"files": files, "missing_nodes": missing_nodes, "accepted": accepted,
            "errors": errors, "comfy_commit": commit, "nodes": len(prompt)}


@app.function(
    image=image,
    volumes={CACHE_DIR: model_cache},
    timeout=15 * 60,
    retries=0,
    max_containers=1,
    scaledown_window=2,
)
def setup_check() -> dict:
    return _check_setup()


@app.local_entrypoint()
def setup():
    import json

    print("OSMINIAI_SETUP " + json.dumps(setup_check.remote()))


@app.local_entrypoint()
def main(image: str, out: str, seed: int = 42):
    with open(image, "rb") as fh:
        picture = fh.read()
    data = picture_to_3d.remote(picture, seed)
    with open(out, "wb") as fh:
        fh.write(data)
    print("OSMINIAI_JOB_DONE 3d", len(data))
