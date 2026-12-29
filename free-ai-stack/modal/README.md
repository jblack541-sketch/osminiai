# Modal cloud GPU jobs (on only while a job runs)

The rented cloud GPUs stay **off**. One starts only when you approve a single job in OSminiAI, under **Free AI Stack > Cloud GPU jobs**, and it shuts down as soon as that job ends. There is no public web address, so nothing outside this computer can wake a GPU.

| File | What it does | GPU |
| --- | --- | --- |
| `modal_3d_pixal3d.py` | Picture to 3D: one picture in, a textured `.glb` model out, using ComfyUI's built-in Pixal3D workflow | L40S (48 GB) |
| `modal_llm_job.py` | Big-model chat: one chat request answered by gpt-oss-20b | L40S (48 GB) |
| `modal_3d_triposg_fallback.py` | Fallback picture to 3D with TripoSG. Shape only, no texture. Not used unless the default cannot be used | L40S (48 GB) |
| `modal_3d_trellis.py`, `modal_llm_burst.py` | **Old always-on endpoints. Do not deploy them.** See below | |

## How a job works

1. Pick the job and the message or picture. Click **Show cost and time**. This only reads your Modal billing. It never starts a GPU.
2. OSminiAI shows what will run, the estimated cost and time, this month's Modal use, and the monthly limit.
3. Nothing starts until you click **Approve and start this job**. Agents cannot approve a job.
4. While it runs, at most one GPU is used. A failed start is not retried. Each job has a hard time limit (15 minutes for chat, 20 minutes for 3D). **Cancel** stops it.
5. When the job ends, for any reason (finished, error, cancel, time limit, or OSminiAI closing), OSminiAI stops the job, checks that no container is left, and shows the actual cost from Modal billing. The next time OSminiAI starts, it checks again for leftovers.
6. 3D results are saved in the OSminiAI workspace under `modal-3d/`.

The monthly limit is $20 by default, under the $30 monthly credit Modal lists for the Starter plan. Check your own credit on Modal's billing page. If this month's use plus the estimate would pass the limit, the job does not start. If billing cannot be read, the job does not start either.

Jobs marked private or 18+ are allowed. The approval then shows one warning: the job and its files leave this PC and go to Modal, Modal's rules apply, and this could limit or ban the account. The owner decides and approves as usual. Sexual content involving minors is refused.

## Setup

1. Install the Modal command and sign in (the kit's `.venv` has it after `install`): `modal setup`.
2. That is all. Jobs need no Modal Secret, no public URL, and no Hugging Face account or token.

The first 3D job builds the ComfyUI container and downloads about 9.3 GB of public model files. That build runs on CPU. Later jobs reuse it.

## Old always-on endpoints: warning

`modal_3d_trellis.py` and `modal_llm_burst.py` were deployed as public web addresses that stayed available. Any request to such an address wakes a GPU, including automatic checks. For example, the local router asks its cloud-burst address for its model list in the background, and that woke the chat GPU. The old 3D endpoint also crashed on startup: it tried to download the gated facebook DINOv3 model without access, and Modal kept restarting it.

Do not run `modal deploy` for these files. If an old app is still deployed, stop it with `modal app stop <app-name>`.

The earlier notes said the TRELLIS.2 path was all MIT. That was wrong: it depended on DINOv3 (DINOv3 License, not MIT) and on RMBG-2.0 (non-commercial).

## 3D licenses

See `LICENSES-3D.md`. Short version: Pixal3D, the TRELLIS.2 decoders and BiRefNet are MIT. The DINOv3 image encoder is under the [DINOv3 License](https://ai.meta.com/resources/models-and-libraries/dinov3-license/), which is not MIT. ComfyUI is GPL-3.0 and runs as a separate program. The template's MoGe step is left out because Microsoft licenses the MoGe weights as non-commercial (CC BY-NC-SA 4.0).

## Costs

- You pay only while a container runs, per second. A cold start adds model loading time.
- Watch usage with `modal billing summary --for "this month"` or on the Modal dashboard.

## Privacy

Everything sent to Modal runs in Modal's cloud. Use it for non-private work only.
