"""
Fallback picture-to-3D on Modal with TripoSG (OSminiAI Free AI Stack). NOT the default.

Shape only: the .glb has geometry but no texture or color. Use it only if the default
Pixal3D job (modal_3d_pixal3d.py) cannot be used.

Runs ONE picture on a cloud GPU and exits. Nothing stays deployed and there is no public
web address. Started only by OSminiAI after the owner clicks Approve. Do not "modal deploy".

Licenses: VAST-AI/TripoSG weights and the TripoSG code are MIT; the bundled DINOv2 image
encoder is Apache-2.0. Background removal uses ZhengPeng7/BiRefNet (MIT), or the picture's
own transparency. Not used: RMBG-1.4 (BRIA, non-commercial), the FlashVDM decoder
(Tencent community license) and diso (CC BY-NC 4.0). use_flash_decoder stays False.
No Hugging Face account or token is needed.

    modal run modal_3d_triposg_fallback.py --image picture.png --out model.glb
"""

import os

import modal

APP_NAME = "osminiai-job-3d-triposg"
GPU = "L40S"
TRIPOSG_COMMIT = "a2fce33522cebc080247ad35ab811aeeedc19581"
TRIPOSG_REVISION = "2c1c516d22d58db486a058d98d31bb6177344e06"
BIREFNET_REVISION = "ee8863f3d5a45cee9a24359528309b5b8b8ced06"
CODE_DIR = "/opt/TripoSG"
BAKED = "/baked-weights"  # saved while the image is built (CPU)
WEIGHTS = "/weights"  # volume mounted here; hides anything baked at the same path
JOB_TIMEOUT_SECONDS = 20 * 60

app = modal.App(APP_NAME)
weights = modal.Volume.from_name("osminiai-triposg-weights", create_if_missing=True)


def _download():
    from huggingface_hub import snapshot_download

    snapshot_download("VAST-AI/TripoSG", revision=TRIPOSG_REVISION, local_dir=BAKED + "/TripoSG")
    snapshot_download("ZhengPeng7/BiRefNet", revision=BIREFNET_REVISION, local_dir=BAKED + "/BiRefNet")


image = (
    modal.Image.debian_slim(python_version="3.12")
    .apt_install("git", "libgl1", "libglib2.0-0")
    .pip_install("torch", "torchvision", index_url="https://download.pytorch.org/whl/cu128")
    .pip_install(
        "diffusers", "transformers", "einops", "huggingface_hub", "opencv-python-headless",
        "trimesh", "omegaconf", "scikit-image", "peft", "jaxtyping", "typeguard",
        "timm", "kornia", "accelerate", "Pillow", "numpy",
    )  # no diso, no pymeshlab, no RMBG
    .run_commands(
        f"git clone https://github.com/VAST-AI-Research/TripoSG.git {CODE_DIR}",
        f"git -C {CODE_DIR} checkout {TRIPOSG_COMMIT}",
    )
    .run_function(_download)
)


def _has_transparency(img) -> bool:
    if img.mode in ("RGBA", "LA") or (img.mode == "P" and "transparency" in img.info):
        alpha = img.convert("RGBA").getchannel("A")
        lo, hi = alpha.getextrema()
        return lo < 250 and hi > 5
    return False


def _birefnet_cutout(img):
    """Opaque picture -> RGBA with BiRefNet's foreground mask as alpha."""
    import torch
    from torchvision import transforms
    from transformers import AutoModelForImageSegmentation

    model = AutoModelForImageSegmentation.from_pretrained(
        WEIGHTS + "/BiRefNet", trust_remote_code=True, local_files_only=True
    ).to("cuda").eval()
    rgb = img.convert("RGB")
    prep = transforms.Compose([
        transforms.Resize((1024, 1024)),
        transforms.ToTensor(),
        transforms.Normalize([0.485, 0.456, 0.406], [0.229, 0.224, 0.225]),
    ])
    with torch.no_grad():
        pred = model(prep(rgb).unsqueeze(0).to("cuda"))[-1].sigmoid().cpu()[0].squeeze()
    mask = transforms.ToPILImage()(pred).resize(rgb.size)
    out = rgb.convert("RGBA")
    out.putalpha(mask)
    del model
    torch.cuda.empty_cache()
    return out


@app.function(
    image=image,
    gpu=GPU,
    volumes={WEIGHTS: weights},
    timeout=JOB_TIMEOUT_SECONDS,
    retries=0,
    max_containers=1,
)
def picture_to_3d(picture: bytes, seed: int = 42) -> bytes:
    import io
    import sys

    import numpy as np
    import torch
    from PIL import Image

    import shutil

    from huggingface_hub import snapshot_download

    for repo, rev, sub in (
        ("VAST-AI/TripoSG", TRIPOSG_REVISION, "TripoSG"),
        ("ZhengPeng7/BiRefNet", BIREFNET_REVISION, "BiRefNet"),
    ):
        if not os.path.isdir(os.path.join(WEIGHTS, sub)):
            if os.path.isdir(os.path.join(BAKED, sub)):
                shutil.copytree(os.path.join(BAKED, sub), os.path.join(WEIGHTS, sub))
            else:
                snapshot_download(repo, revision=rev, local_dir=os.path.join(WEIGHTS, sub))
    weights.commit()

    sys.path.insert(0, CODE_DIR)
    sys.path.insert(0, os.path.join(CODE_DIR, "scripts"))
    from image_process import prepare_image
    from triposg.pipelines.pipeline_triposg import TripoSGPipeline

    img = Image.open(io.BytesIO(picture))
    img.load()
    if not _has_transparency(img):
        img = _birefnet_cutout(img)
    path = "/tmp/osminiai_input.png"
    img.convert("RGBA").save(path)

    # The picture carries its own alpha now, so TripoSG never calls a background remover.
    prepared = prepare_image(path, bg_color=np.array([1.0, 1.0, 1.0]), rmbg_net=None)
    pipe = TripoSGPipeline.from_pretrained(WEIGHTS + "/TripoSG").to("cuda", torch.float16)
    outputs = pipe(
        image=prepared,
        generator=torch.Generator(device=pipe.device).manual_seed(int(seed)),
        num_inference_steps=50,
        guidance_scale=7.0,
        use_flash_decoder=False,
    ).samples[0]
    import trimesh

    mesh = trimesh.Trimesh(outputs[0].astype(np.float32), np.ascontiguousarray(outputs[1]))
    data = mesh.export(file_type="glb")
    if data[:4] != b"glTF":
        raise RuntimeError("Output file is not a GLB")
    return data


@app.local_entrypoint()
def main(image: str, out: str, seed: int = 42):
    with open(image, "rb") as fh:
        picture = fh.read()
    data = picture_to_3d.remote(picture, seed)
    with open(out, "wb") as fh:
        fh.write(data)
    print("OSMINIAI_JOB_DONE 3d-triposg", len(data))
