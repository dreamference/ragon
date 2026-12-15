# Models

Every model Ragon can serve is listed in its model registry, together with the exact server
settings it runs with on a DGX Spark. Choosing a model chooses all of its settings, so there is nothing
to tune by hand.

How well the default model solves real coding tasks, release by release, is on the
[Benchmarks](../reference/benchmarks.md) page.

## The registry

| Alias | Model | Parameters | Precision | Memory needed | Images |
|---|---|---|---|---|---|
| **`qwen3.8-27b-nvfp4-dflash2`** (default) | Qwen3.8-27B, NVFP4, with DFlash2 speculative decoding, served by ragon-serve (SGLang with `--engine sglang`) | 27B | NVFP4 | 20 – 70 GB | yes (ragon-serve and SGLang) |
| `qwen3.8-27b-dflash2-draft` | DFlash2 drafter for Qwen3.8-27B (not served on its own) | ~1B | NVFP4 | 1 – 2 GB | no |
| `qwen3.8-27b-minima-nvfp4-dflash2` (candidate, under evaluation) | Qwen3.8-27B with every layer in NVFP4 ("Minima"), same server settings and drafter as the default | 27B | NVFP4 | 19 – 70 GB | no |
| `qwen3.8-flash-next-nvfp4-mtp` (trial candidate) | Qwen3.8-Flash-Next (125B with 6B active, 51B n-gram table, 4B MTP head), QAD NVFP4 with MTP speculative decoding, served by vLLM | 180B | NVFP4 | 100 – 115 GB | yes |

List them, with their Hugging Face repositories, on your machine:

```bash
ragon-admin model list
```

## The default model

`qwen3.8-27b-nvfp4-dflash2` is RadixArk's NVFP4 quantisation of Qwen3.8-27B, with DFlash2
speculative decoding: a small drafter proposes 12 tokens at a time and the model checks them in one
pass. Its output is exactly what the model alone would write; the drafter changes the speed, never
the answer. The recipe follows
[hasso5703/dgx-spark-qwen38](https://github.com/hasso5703/dgx-spark-qwen38), measured on a DGX Spark.

### ragon-serve, the default engine

The default model is served by **ragon-serve**, the server of
[ragon-engine](https://github.com/dreamference/ragon-engine). In 0.9.9.2 it serves the DGX Spark (CUDA); <strong class="new-0910">New in 0.9.10</strong> (0.9.10 is coming in December 2026) brings `ragon-serve` to Apple silicon Macs (Metal; the Mac node comes in 0.9.10.1), Windows 11 on AMD Ryzen AI Max (native HIP; the engine package ships in 0.9.10, the Windows node comes in 0.9.10.1, about a week after 0.9.10) and Linux on AMD Ryzen AI Max (`ragon-serve-hip`).
SGLang is one flag away on DGX Spark (see [Going back to SGLang](#going-back-to-sglang)); `--engine ragon` names
ragon-serve explicitly.

What it gives you:

- **Paged KV cache and four conversations at once** (<strong class="new-0910">New in 0.9.10</strong>): `ragon-serve` uses a paged KV pool by default, supporting the model's full 262,144-token window and giving each of four concurrent sessions a 196,608-token context in the default setup. A fourth task, a phone chat or the desktop app's second window does not queue behind the others.
- **Copy-on-write true fork** (<strong class="new-0910">New in 0.9.10</strong>): branching a conversation or running parallel attempts shares existing KV pages copy-on-write instead of reading the prompt again (`0.630 s` base first token at `10K x 8` on DGX Spark; `0.483 s` batch-gap candidate in final testing vs `0.606 s` on SGLang; final figures come with the release).
- **Single-session scratch trim on Windows HIP** (<strong class="new-0910">New in 0.9.10</strong>): starting the Windows HIP server with `--sessions 1` omits side-prefill scratch buffers that only multi-session servers use (in final testing on the release head).
- **Memory sized at start** from what the machine has free (see [Memory](#memory)), with a plain-words start refusal on **32 GiB** hosts (<strong class="new-0910">New in 0.9.10</strong>).
- **Conversations take fair turns**: a long prompt being read does not stall the answers of the
  others.
- **A small image**: ragon-serve's Docker image is under 1 GB, against SGLang's 34 GB, so the first
  start pulls much less.
- **The same `/v1` API on the same port** with either engine, the same checkpoint and drafter, the
  same container limits and the same memory-safety checks before a load.

#### Structured output and image input by platform

<p><strong class="new-0910">New in 0.9.10</strong> Capabilities per node backend in 0.9.10 (0.9.10 is coming in December 2026):</p>

| Node platform | Engine backend | Structured JSON output | Image input |
| --- | --- | --- | --- |
| **NVIDIA DGX Spark and compatible machines** (128 GB) | `ragon-serve` (CUDA) & SGLang | Yes | Yes |
| **Apple silicon Mac** (M5 Max & M5 Pro, 64 GB / 128 GB) | `ragon-serve` (Metal, Q4 projections & Neural Engine on by default) | In final testing | Arrives in 0.9.11; 0.9.10 refuses image requests with an HTTP 400 error (`"images are not supported on the Metal backend"`) |
| **Windows 11 on AMD Ryzen AI Max+ 395** (64 GB / 128 GB) | `ragon-serve.exe` (native HIP) | Built in (`28/28` CTest; composed soak in final testing) | Refused in 0.9.10 with an HTTP 400 error (`"images are not supported on the HIP backend"`) |
| **Linux on AMD Ryzen AI Max+ 395** (64 GB / 128 GB) | `ragon-serve-hip` (HIP container) | Built in (live structured gate in final testing) | Refused in 0.9.10 with an HTTP 400 error (`"images are not supported on the HIP backend"`) |

When SGLang is still used on DGX Spark:

- **LoRA adapters on older images.** `ragon-serve` serves LoRA adapters directly when its pinned build advertises `lora-adapters`; on a node with an older image and an adapter installed, `server start` falls back to SGLang and says so.
- **Custom server API key**: `server start --api-key` requires `--engine sglang` (Ragon's own account and `sk-ragon-` API keys are enforced by the node gate in front of `ragon-serve`).

`server start` checks the NVFP4 output and a tool call before it reports ready. If ragon-serve fails
one of them, or stops before it answers, it says so and prints the command to go back to SGLang; it
never switches engine by itself.

#### Memory

ragon-serve plans its whole footprint before it allocates anything: the weights, scratch space, a
fixed part for each of the four conversations, the drafter, and the pool of pages that holds their
contexts. The pool takes what is free at that moment, so the same release sizes itself differently on
a machine with the desktop session closed and on one with a browser and other services resident.
`ragon-admin server start` runs the same plan first and refuses to start, naming the shortfall, when the
host would be left without room (the check described in [Troubleshooting](#troubleshooting)).

What this means in practice:

- **64 GB entry tier and 128 GB full tier** (<strong class="new-0910">New in 0.9.10</strong>): on an Apple silicon Mac the server fits the number of conversations to the memory that is free when it starts and says so on its start line. A 64 GB Mac starts two conversations of 131,072 tokens, or one when other apps hold memory; a 128 GB Mac starts four of 262,144 when idle and fewer with apps open; a 256 GB Mac starts eight. Ask the running server (`/metrics`, the Admin page) for the number it started with.
- **A Mac with 32 GB starts with a warning** (<strong class="new-0910">New in 0.9.10</strong>): it is below the 36 GB the model is sized for. The server starts and prints the warning with what it started with, and the Admin page shows it as a problem on that node; expect one short conversation at a time. Requests are still refused with the `host_memory_low` reason when memory runs short, so the machine stays usable.
- **32 GiB hosts other than Macs are refused in plain words** (<strong class="new-0910">New in 0.9.10</strong>): starting `ragon-serve` on a 32 GiB machine (a Mac starts with the warning above) exits with status `3` and one plain sentence naming the installed memory, the host reserve and what the 27B model needs.
- Free memory before you start the server for the best result; closing the desktop session on the
  machine recovers the most.
- The context a conversation can reach is not reduced; what shrinks on a loaded machine is the number
  of long conversations that fit at once. An idle conversation's pages are reclaimed first.
- While serving, a request that arrives when the host is nearly out of memory is answered with HTTP
  503 and the reason, instead of risking the whole machine.

`ragon-admin status` shows the running engine, its commit, the number of conversations
(sessions) and the batch, and whether the KV cache is paged.

<!-- TODO: host memory in use while serving at four sessions (measured), and the free-memory
     figure below which the start is refused. -->

#### Prefix sharing and its privacy scope

Agents begin every conversation with much of the same text: the system prompt, the tool list, the
repository's instructions. ragon-serve keeps the computed form of such beginnings and reuses it, so a
new conversation that starts with text the server has already read does not read it again.

Sharing is limited on purpose. `ragon` marks every request with a **scope**, an opaque hash of the
owner and the repository the conversation is working in, in the `X-Ragon-Share-Scope` header, and the
server reuses a beginning only for requests with the same scope. Two repositories, or two owners on a
shared machine, never share, even when their texts are identical; a repository's own conversations
share with each other. The scope is a hash: the server never sees the repository's name or path, and
the header carries nothing readable.

- It saves reading time only. Whether a beginning was reused never changes the answer.
- **`--auto-prefix` is off by default** (<strong class="new-0910">New in 0.9.10</strong>): a request that carries no `X-Ragon-Share-Scope` header shares only within its own conversation (or within its active LoRA adapter scope when `--auto-prefix` is explicitly enabled on the server).
- Nothing leaves the machine: the shared store is memory of the model server on this node.

<!-- TODO: confirm against the pinned engine that a request
     without it shares nothing across conversations; confirm what `ragon` sends from which release. -->

#### Going back to SGLang

For one start:

```bash
ragon-admin server stop && ragon-admin server start --engine sglang
```

or to keep it, in `~/.config/dreamference/config.toml` (or `DREAMFERENCE_SERVER_ENGINE=sglang`):

```toml
server_engine = "sglang"
```

Remove the line (or set `server_engine = "ragon"`) to follow the default again. With
[`ragon-admin adapter`](../reference/admin.md#ragon-admin-adapter) adapters installed, `server start` stays on ragon-serve when
the engine build serves adapters; with an older build it uses SGLang by itself and says so. `--engine sglang`
always works.
SGLang keeps its own limits and settings, below.

#### Troubleshooting

| What you see | What it means | What to do |
|---|---|---|
| `ragon-serve` exits with status `3` naming installed memory, host reserve and model GiB (<strong class="new-0910">New in 0.9.10</strong>) | The machine has 32 GiB and is not a Mac (a 32 GB Mac starts with a warning) | Use the machine as a client connected to a 64 GB+ node ([Nodes](../nodes/overview.md)) |
| `server start` says "Not enough memory to start ragon-serve" and prints a plan, the load peak and the missing amount | The plan for four conversations at 196,608 tokens, plus the load peak, does not fit in the memory free now | Free memory (close the desktop session, stop other large services), or `ragon-admin server start --engine sglang` |
| `server start` reports a failed NVFP4 or tool-call check and prints the way back | The engine started but its output failed a check | Run the printed `--engine sglang` command, and report it with `ragon-admin server logs` |
| A request is answered with HTTP 503 and a `host_memory_low` reason | The machine is nearly out of memory; the server refuses new work to protect the host | Free memory and retry; the work already running continues |
| A new conversation waits | Four are already running (or kept warm) | It starts when one finishes; recently used conversations are protected for 30 seconds |
| Which engine is running? | | `ragon-admin status` |
| Logs | | `ragon-admin server logs` |

<!-- TODO: check each row against the pinned engine's messages; confirm the 503 body shape. -->

### SGLang, the fallback (`--engine sglang`)

SGLang serves the default model with `--engine sglang`. It reads images and serves LoRA
adapters, and its speed comes from the same DFlash2 drafter.

Measured on a DGX Spark, single-stream, with 12 draft tokens (`scripts/decode_speed.py`):

| Output | Tokens per second |
|---|---|
| Prose | 32.0 |
| Code | 68.6 |
| JSON | 84.1 |
| Reading a prompt | ~1,800 (a 13K-token prompt in 7.3 s; ~1,000 at 116K tokens) |

It reads images, holds a 262K-token context (a fact planted in the middle of a 116K-token prompt was
found), and while serving leaves about 38 GB of memory free, so several agents can work at once:
four `ragon` tasks in parallel finished in 23 seconds.

Server settings it runs with when you choose it (from the registry):

| Setting | Value |
|---|---|
| Server | SGLang v0.5.21, pinned by digest |
| Checkpoint | `RadixArk/Qwen3.8-27B-NVFP4`, pinned commit |
| Context length | 262,144 tokens |
| Concurrent requests | 8 |
| Memory fraction | 0.50 |
| Speculative decoding | DFlash2, `dreamference/qwen3.8-27b-dflash2-nvfp4-scalesearch` (NVFP4 with searched scales, downloaded from Ragon's GitHub release assets and checked by SHA-256), 12 tokens |
| Tool calls / reasoning parsers | `qwen3_coder` / `qwen3` |
| Thinking | `ragon` asks for none; chat thinks at medium effort unless told otherwise |
