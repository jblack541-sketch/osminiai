# Bot jobs and automatic model selection

Start with `osminiai run --task "Write a garden planner in index.html"`. Describe the result you want, including file names and how to check the work. For example, try “Write a one-page garden planner in index.html, then read it back and check that it includes a planting calendar.”

Before accepting **Finish**, the agent checks the virtual workspace for explicitly named outputs with common file extensions. Existing files count. If an output is missing, the agent logs the rejection in the run history and Activity and asks the model to create it with `vfs_write`. Retries count toward the step limit. This check verifies existence only.

The standalone Auto Agent tab has moved into Settings. Open **Overview → Model routing** for preferences, **Activity → Recent bot runs** for progress or **Team & Remote** for named bot runs. Use `osminiai agent status RUN_ID --json` for the full state. **Cancel** stops further steps, though a request already in progress may take time to return. **Resume** continues a cancelled or failed job from its saved state.

## Preview or start a job

```sh
osminiai agent pick --task "Review this SQL query" --json
osminiai team run --bot "Review Bot" --task "Review this SQL query" --pick-only
osminiai run --task "Review this SQL query" --bot "Review Bot" --post-to-team
```

Use `--job-type` with coding, writing, vision, long_context or quick_reply to override automatic classification. Use `--model` with a provider ID, available model name or provider:model. An unavailable pin fails. Omit it for automatic failover.

POST `{"task":"Review this SQL query","bot":"Review Bot"}` to `/api/bots/pick` (alias `/api/agent/pick`) for the model, provider, PC state and Activity line. Optional fields include job_type, model, explicit, context_tokens and record. Named previews record by default. POST to `/api/bots/run` (alias `/api/team/run`) to start, optionally including session, max_steps and post_to_team. The response includes run_id, pick and state. Poll `GET /api/agent/runs/{run_id}` for last_pick and final_answer. The runner rechecks capacity and availability at each step.

## Choose free models and add keys

Open **Provider keys and availability**. The router ranks free providers by PC load and job type, using the following order to resolve ties and skipping disabled providers, missing keys, limits and models without enough room for the task.

1. Kilo Gateway needs no key.
2. Munito
3. DL.new
4. Gemini
5. Cloudflare
6. Requesty (`google/gemma-4-31b-it`)
7. Groq
8. OpenRouter models marked `:free`
9. Vaaya (`vaaya/free`)
10. Wireseal is optional and starts disabled.
11. Pollinations

OpenRouter models ending in `:free` on the official OpenRouter endpoint need no paid-use approval. Other custom remote models and endpoints require approval, including saved overrides.

An HTTP 402 puts the provider on cooldown until midnight UTC. The agent retries an empty or unreadable reply once if limits permit.

Use **Get free key ↗** beside a provider to open its own site in a new tab. Sign in there, create a key and paste it into the password field. Cloudflare also needs your Account ID. Choose **Save**, then check **Enabled**. Use **Clear** to remove credentials or turn off **Enabled** to skip a provider without deleting its key.

Keys are stored locally in OSminiAI's settings. A key is sent only to its configured provider for authentication and is never shared with other models. Protect your local settings files. Online providers receive the job and relevant context, which can include file contents. For private work, disable online providers before starting.

**Paid models are off by default.** The router skips models marked as paid unless you explicitly enable **Allow paid models** or use `--allow-paid` for a job. The saved setting applies to new CLI jobs too. Check the provider's own billing limits before opting in.

## Local models and PC load

OSminiAI discovers installed Ollama and LM Studio models at the start of a job or resume. The default addresses are `127.0.0.1:11434` and `127.0.0.1:1234`. The panel shows current load. Activity records routing decisions when they change.

- **Only when idle** is the default. Before each step the agent checks GPU and CPU use, available memory and running applications. Above 25% GPU use or while a heavy app such as ComfyUI, Blender or a recognized game is running, it skips local models entirely. Above 60% CPU use or below 2048 MB available RAM, local models move behind online providers. The agent can switch back during the same job.
- **Prefer local always** puts local models first even when the PC is busy.
- **Never** excludes local models. Unchecking **Use local models when my PC is idle** selects this option.

After a successful call to any local provider, the agent records the end time and any measured pre-call idle baseline in `agent_local_end.json` in the OSminiAI home. For 18 seconds by default, steps and jobs sharing that home immediately reuse idle CPU and GPU utilization for routing, even when readings plateau. Consecutive local calls preserve that baseline. Online calls and resource checks never restart the window. Busy fallback calls and old timestamp-only files supply no idle baseline. Set `settling_seconds` to 0 to disable the discount.

Recognized heavy apps count as busy immediately. RAM and VRAM checks always use current readings. The agent records GPU memory after a live local call. If free VRAM then drops by more than 512 MiB after accounting for the local Ollama model via `/api/ps`, routing uses live GPU utilization. Unrecognized workloads without a corresponding memory change can be mistaken for residual load during the window. Windows checks accessible Python command lines for ComfyUI using native APIs. The dashboard shows raw readings.

Coding steps favor coding models and larger models. Short tasks and summaries favor smaller ones. Without GPU readings, idle routing checks available RAM with 1024 MB reserved.

Ollama requests use native `/api/chat` with streaming off, `num_ctx` for context and `num_predict` for output. The agent caches `/api/show` per model for the job and estimates the f16 KV cache from attention dimensions and full-attention layers. Missing cache metadata defaults to 64 KiB per token. For cold starts and partially loaded models with VRAM readings, the budget includes free VRAM and the same model’s GPU allocation from `/api/ps`, minus model weights and 512 MiB of headroom by default. Unknown weights use the loaded size or 4096 MiB. These estimates cannot guarantee GPU residency.

A fully GPU-resident model (within 1 MiB) can reuse its existing context with at least 128 MiB free if the request fits and the context respects the model limit. Runtime size can be smaller than the installed file. Growth charges only the extra KV cache against free VRAM after reserving configured headroom (at least 128 MiB).

The agent normally starts at 8192 tokens and reuses a loaded context when it fits the memory budget, model limits and request. Activity and the run log show context changes. The agent estimates the complete handoff, tool schemas and output before sending. If Ollama cannot fit the request, even as a fallback, the step goes to an eligible free online provider or fails with a context error.

To tune the defaults, edit the `local` object in `agent_providers.json` or POST a partial update to `/api/agent/providers/settings`.

```json
{"local":{"policy":"idle","settling_seconds":18,"max_gpu_util_pct":25,"max_cpu_util_pct":60,"min_free_ram_mb":2048,"vram_headroom_mb":512,"heavy_app_names":["MyRenderer.exe"]}}
```

Load checks run locally. Local preference still permits online handoffs with job context. Disable all online providers for private work and use loopback model endpoints. Routing never enables paid fallback automatically.

## What happens when a model switches?

If a provider hits a limit, refuses the request or fails to reply correctly, the agent tries the next eligible provider. It carries over the original goal, plan, decisions, files touched and recent results. Older conversation can be summarized to fit the next model.

Before taking another action, the new model restates the goal and next step. The anti-drift check compares those with the saved task. If they don't match closely enough, the agent reminds the model what to do. Review the result before relying on it.

Before the first workspace write, the agent creates an undo snapshot. Use the snapshot named for the run to restore the workspace. Disk copies made with `--out-dir` are separate and aren't restored by the snapshot.

## OSminiAI tools

Every provider uses the same OSminiAI tools. Models have no direct access to the host filesystem or shell. The Live Log shows each call and model switch. Activity records each call as `agent_tool` with its run ID, provider, tool name and success flag.

- Work in the virtual workspace with `vfs_list`, `vfs_read`, `vfs_write`, `vfs_delete`, `vfs_glob` and `vfs_search`.
- Save and restore workspace versions with `snapshot_create`, `snapshot_list` and `snapshot_rollback`. Rollback takes a snapshot ID.
- Discover recipes with `skill_list` and supply input variables to `skill_run`.
- Use `adapters_list` to discover installed tools for headless OSminiBrowser, Blender and other adapters. Pass the adapter ID, registered action and JSON arguments to `adapter_run`. If the adapter or action is missing or unknown, the error includes available actions and an example. Browser results are shortened for model history and handoffs. The run file (`adapter_results`) and Activity (`agent_tool` events) retain full adapter results.
- Run a program through `osminiai_exec` with an argument array. OSminiAI enforces session permissions and `NativePolicy`.
- Save and retrieve information with `memory_put`, `memory_get` and `memory_search`.
- Write an Activity note with `activity_post`. Use `team_post` for a Team update. If Team is unpaired, Activity explains why the message wasn't sent.
- Return the answer with `finish`.

## Command line

```sh
osminiai agent providers
osminiai agent run "Create index.html and check it" --out-dir ./site
osminiai agent export ./workspace-copy
osminiai agent status
osminiai agent status RUN_ID
osminiai agent cancel RUN_ID
osminiai agent resume RUN_ID
```

When Desktop or `osminiai ui` is running for the same home, the CLI forwards jobs, status queries, cancellation, resume, provider queries and exports to that app over loopback. Its Activity view includes the job. The CLI writes exports on your machine. With no matching live app or with `--memory-only`, the CLI starts its own kernel.

Replace `RUN_ID` with the ID shown by `status`. Use `--max-steps 20` to set the step budget (20 by default). Resume gives the job another step budget.

For switch testing, `--max-calls-per-provider 5` limits only the first provider the run uses. Add `--cap-provider groq` to limit Groq instead. Use an ID from `agent providers`. Retries and goal checks count toward the limit. Resume keeps the selected provider and its used call count. Other providers keep their normal quotas.

Writes stay in the VFS during the run. After successful completion, `osminiai agent run --out-dir <dest>` exports the entire default workspace, including pre-existing files. Use `osminiai agent export <dest>` to copy the current workspace independently, including after a resume. Choose an empty directory. Matching files are replaced and unrelated files remain. Export rejects parent traversal and destination symlinks.

Progress goes to standard error. The summary and answer go to standard output. For machine-readable output, put `--json` before or after `agent`, or after its subcommand, as in `osminiai --json agent status`, `osminiai agent --json status` or `osminiai agent status --json`.

Both `agent run` and `agent resume` print the job result and exit with code 0 for Completed or 1 for Failed or Cancelled. Successful status and list queries exit with code 0 regardless of job status.
