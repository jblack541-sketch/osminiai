"""
TRELLIS.2 image-to-3D endpoint on Modal (OSminiAI Free AI Stack).

Turns one image into a textured .glb mesh with Microsoft TRELLIS.2-4B (MIT license).
The GPU container runs only while requests are coming in, then scales to zero.

Setup (on your own computer):
    pip install modal
    modal setup
    # In the Modal dashboard, create a Secret named "free-stack-auth"
    # with key API_TOKEN set to a long random string you choose.
    modal deploy modal_3d_trellis.py

Call it (use the URL printed by deploy, and your API_TOKEN):
    base64 -w0 sample.png > sample.b64          # Linux; on macOS use: base64 -i sample.png
    curl -X POST "$MODAL_3D_URL" \
      -H "Authorization: Bearer $API_TOKEN" \
      -H "Content-Type: application/json" \
      -d "{\"image_base64\": \"$(cat sample.b64)\", \"resolution\": 1024}" \
      --output model.glb

Privacy: anything you send here goes to Modal's cloud. Do not send private images.
TRELLIS.2 asks for an NVIDIA GPU with at least 24 GB of memory, so this uses an L40S (48 GB).
The first image build compiles CUDA extensions and can take a long time.
"""

import base64
import hmac
import io
import os

import modal
from fastapi import Request

APP_NAME = "free-stack-trellis2"
MODEL_ID = "microsoft/TRELLIS.2-4B"
GPU = "L40S"
CACHE_DIR = "/cache"

PIPELINE_TYPES = {512: "512", 1024: "1024_cascade", 1536: "1536_cascade"}

app = modal.App(APP_NAME)

# Model weights are cached in a Volume so cold starts do not download them again.
hf_cache = modal.Volume.from_name("free-stack-hf-cache", create_if_missing=True)

image = (
    modal.Image.from_registry("nvidia/cuda:12.4.1-devel-ubuntu22.04", add_python="3.11")
    .apt_install("git", "sudo", "build-essential", "clang", "libgl1", "libglib2.0-0",
                 "libeigen3-dev", "libjpeg-dev")
    .pip_install(
        "torch==2.6.0",
        "torchvision==0.21.0",
        index_url="https://download.pytorch.org/whl/cu124",
    )
    .pip_install("fastapi[standard]", "pillow", "numpy", "huggingface_hub")
    .run_commands(
        "git clone -b main https://github.com/microsoft/TRELLIS.2.git --recursive /opt/TRELLIS.2",
        # Official installer for dependencies and CUDA extensions.
        # Run under bash because Ubuntu's /bin/sh (dash) drops flags passed to sourced scripts.
        "cd /opt/TRELLIS.2 && bash -c 'source ./setup.sh --basic --flash-attn --nvdiffrast --nvdiffrec"
        " --cumesh --o-voxel --flexgemm && python -c \"import o_voxel, cumesh, nvdiffrast, flex_gemm\"'",
        gpu=GPU,
    )
    # setup.sh's own flash-attn install fails (build isolation cannot see torch), so add the prebuilt wheel here.
    .run_commands(
        "python -m pip install --index-url https://pypi.org/simple https://github.com/Dao-AILab/flash-attention/releases/download/v2.7.3/flash_attn-2.7.3%2Bcu12torch2.6cxx11abiFALSE-cp311-cp311-linux_x86_64.whl"
        " && PYTHONPATH=/opt/TRELLIS.2 python -c \"import flash_attn, o_voxel, cumesh, nvdiffrast, flex_gemm; from trellis2.pipelines import Trellis2ImageTo3DPipeline\"",
        gpu=GPU,  # flex_gemm imports Triton, which needs a GPU present
    )
    .env(
        {
            "HF_HOME": CACHE_DIR,
            "OPENCV_IO_ENABLE_OPENEXR": "1",
            "PYTORCH_CUDA_ALLOC_CONF": "expandable_segments:True",
            "PYTHONPATH": "/opt/TRELLIS.2",
        }
    )
)


def _check_auth(request: Request) -> None:
    from fastapi import HTTPException

    expected = os.environ.get("API_TOKEN", "")
    header = request.headers.get("authorization", "")
    given = header[7:].strip() if header.lower().startswith("bearer ") else ""
    if not expected or not given or not hmac.compare_digest(given, expected):
        raise HTTPException(status_code=401, detail="Missing or invalid bearer token")


@app.cls(
    image=image,
    gpu=GPU,
    volumes={CACHE_DIR: hf_cache},
    secrets=[modal.Secret.from_name("free-stack-auth")],
    timeout=15 * 60,
    scaledown_window=60,  # container stops about a minute after the last request
    max_containers=2,
)
class Trellis2:
    @modal.enter()
    def load(self):
        from trellis2.pipelines import Trellis2ImageTo3DPipeline

        self.pipeline = Trellis2ImageTo3DPipeline.from_pretrained(MODEL_ID)
        self.pipeline.cuda()
        hf_cache.commit()

    @modal.fastapi_endpoint(method="POST", docs=False)
    async def generate(self, request: Request):
        """POST JSON: {"image_base64": "...", "resolution": 512|1024|1536, "seed": 42}. Returns a .glb file."""
        from fastapi import HTTPException
        from fastapi.responses import Response
        from PIL import Image
        import o_voxel

        _check_auth(request)

        try:
            item = await request.json()
        except Exception:
            raise HTTPException(status_code=400, detail="Body must be JSON")

        raw = str(item.get("image_base64", ""))
        if not raw:
            raise HTTPException(status_code=400, detail="image_base64 is required")
        if raw.lstrip().startswith("data:") and "," in raw[:128]:
            raw = raw.split(",", 1)[1]
        try:
            img = Image.open(io.BytesIO(base64.b64decode(raw)))
            img.load()
        except Exception:
            raise HTTPException(status_code=400, detail="image_base64 is not a valid image")

        resolution = int(item.get("resolution", 1024))
        if resolution not in PIPELINE_TYPES:
            raise HTTPException(status_code=400, detail="resolution must be 512, 1024 or 1536")
        seed = int(item.get("seed", 42))

        mesh = self.pipeline.run(img, seed=seed, pipeline_type=PIPELINE_TYPES[resolution])[0]
        mesh.simplify(16777216)  # nvdiffrast limit
        glb = o_voxel.postprocess.to_glb(
            vertices=mesh.vertices,
            faces=mesh.faces,
            attr_volume=mesh.attrs,
            coords=mesh.coords,
            attr_layout=mesh.layout,
            voxel_size=mesh.voxel_size,
            aabb=[[-0.5, -0.5, -0.5], [0.5, 0.5, 0.5]],
            decimation_target=int(item.get("decimation_target", 200000)),
            texture_size=int(item.get("texture_size", 2048)),
            remesh=True,
            remesh_band=1,
            remesh_project=0,
            verbose=False,
        )
        buf = io.BytesIO()
        glb.export(buf, extension_webp=True)
        return Response(
            content=buf.getvalue(),
            media_type="model/gltf-binary",
            headers={"Content-Disposition": 'attachment; filename="model.glb"'},
        )
