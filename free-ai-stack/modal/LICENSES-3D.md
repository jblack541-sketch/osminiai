# Licenses for the cloud 3D jobs

Checked on Dec 29, 2026 from the Hugging Face and GitHub pages named below. Nothing here is legal advice. Nobody accepts a license for you: read the linked license before you use or share these files.

No Hugging Face account or token is needed. Every file below is public (not gated).

## Default: picture to textured 3D (ComfyUI Pixal3D workflow)

| File | Where it comes from | License |
| --- | --- | --- |
| `diffusion_models/pixal3d_int8_convrot.safetensors` | Comfy-Org/Pixal3D (repack of TencentARC/Pixal3D) | MIT |
| `vae/trellis_2_shape_vae_bf16.safetensors` | Comfy-Org/Pixal3D (from Microsoft TRELLIS.2) | MIT |
| `vae/trellis_2_texture_vae_bf16.safetensors` | Comfy-Org/Pixal3D (from Microsoft TRELLIS.2) | MIT |
| `clip_vision/dino_v3_L_naf_fp32.safetensors` | Comfy-Org/Pixal3D | DINOv3 part: **DINOv3 License** (Meta). NAF part: Apache-2.0 (valeoai/NAF) |
| `background_removal/birefnet.safetensors` | Comfy-Org/BiRefNet (repack of ZhengPeng7/BiRefNet) | MIT |
| ComfyUI program, pinned to v0.50.0 (commit 908b255d84823bcd8449ce149bdd1ef3706a6490) | github.com/comfyanonymous/ComfyUI | GPL-3.0 |
| Workflow template "Pixal3D & TRELLIS.2: Image to Model" | github.com/Comfy-Org/workflow_templates | MIT |

**The whole 3D path is not MIT.** The DINOv3 image encoder is under the DINOv3 License: https://ai.meta.com/resources/models-and-libraries/dinov3-license/

Main limits of the DINOv3 License:
- You may use, change and share the DINOv3 files. If you share them, or anything derived from them, you must give the other person a copy of the DINOv3 License and follow it.
- If you share them, you must clearly show "Built with DINOv3" on a related website, user interface, or product documentation.
- No use for military or warfare purposes, nuclear uses, espionage, making or using guns or illegal weapons, anything covered by ITAR, or uses banned by trade sanctions.
- If you sue Meta over the DINOv3 materials, your license ends.

Comfy-Org is ComfyUI's official model repository. Its Pixal3D model card labels the DINOv3 file with Meta's DINOv3 License, and that license allows sharing under its terms. The original facebook/dinov3 page asks for access approval; this job does not use that page.

ComfyUI is GPL-3.0. It runs as a separate program inside the cloud container (`python main.py`, started with `--disable-all-custom-nodes`). None of its code is copied into OSminiAI. No custom nodes are installed.

Not used, on purpose:
- **MoGe** (`moge_2_vitl_normal_fp16.safetensors`). Comfy-Org/MoGe labels it MIT, but Microsoft's own pages (github.com/microsoft/MoGe and huggingface.co/microsoft/moge-2-vitl-normal) say the MoGe **weights** are **CC BY-NC-SA 4.0, non-commercial only**. The template uses MoGe only to estimate the camera's field of view. This job leaves MoGe out and uses Pixal3D's own default field of view, 49.13 degrees, which the Pixal3D Conditioning node offers when no MoGe value is connected.
- The TRELLIS.2 main model (`trellis_2_int8_convrot.safetensors`). The template switch stays on Pixal3D, so it is not needed or downloaded.
- Microsoft's own TRELLIS code and Step1X-3D, because they use nvdiffrast, which has a non-commercial license. ComfyUI v0.50.0's requirements and its built-in 3D nodes do not use nvdiffrast, nvdiffrec, flexicubes or diso.
- The old TRELLIS.2 endpoint (`modal_3d_trellis.py`), which crashed because it tried to download the gated facebook DINOv3 model and used briaai/RMBG-2.0 (gated, non-commercial).

Pixal3D NOTICE (TencentARC/Pixal3D): Pixal3D itself is MIT. Its NOTICE lists dinov2 (Apache-2.0) and TRELLIS.2, Direct3D-S2 and MoGe (MIT, for those projects' code). It does not mention DINOv3; the DINOv3 part is in Comfy-Org's merged `dino_v3_L_naf_fp32.safetensors`, described above.

## Fallback: picture to 3D shape only (`modal_3d_triposg_fallback.py`)

| Part | License |
| --- | --- |
| VAST-AI/TripoSG weights and code | MIT |
| DINOv2 image encoder bundled in VAST-AI/TripoSG | Apache-2.0 |
| ZhengPeng7/BiRefNet background removal | MIT |

Shape only, no texture, about 8 GB of weights. `use_flash_decoder=False` stays set. Not installed or used: diso (CC BY-NC 4.0), the FlashVDM decoder (Tencent community license, excludes the EU, UK and South Korea), RMBG-1.4 (BRIA, non-commercial). Opaque pictures get their background removed with BiRefNet; transparent PNGs use their own transparency.
