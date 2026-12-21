# Apple silicon Mac

<p>The macOS client and desktop app, which use a node over your network, ship from 0.9.10; the Mac node is available from 0.9.10.1. Ragon runs the model directly on an Apple silicon Mac (<strong>M5 Max</strong> and <strong>M5 Pro</strong>) with full node support; this page describes that node, measured on 0.9.10 engine builds.</p>

The speed table below is generated from dated measurements (10 December 2026 on build `dfa377f5`, rows marked `†` on `f797cfb5`, against Splash 1.7.4) and shows how Ragon on Metal compares with Splash, the fastest competing Mac server measured on the same machines.

## Supported hardware and memory tiers

| Item | Requirement |
| --- | --- |
| Apple silicon chip | **Apple M5 Max** or **Apple M5 Pro** (full speed); an older Apple silicon chip with at least 48 GB is admitted as slower, labelled **Older-Mac mode** ([below](#slower-mode)) |
| Unified memory | **64 GB** (entry tier) or **128 GB** (full tier) |
| Operating system | macOS 27.2 or newer (`arm64`) |
| Macs below 36 GB | The installer and `ragon server` start with a clear warning (expect one short conversation at a time, and requests refused while other apps use memory); they are not refused |

Run the pre-install hardware check before downloading the model ([Will it run on your machine?](../get-started/will-it-run.md)):

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/fit.sh | sh
```

Install the node on an M5 Max or M5 Pro with 64 GB or more of unified memory; run it once with `--dry-run` first to see every step without changing anything:

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash -s -- --role node --dry-run
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash -s -- --role node
```

The install checks the Mac first: the chip (M5: full speed; older Apple silicon with enough memory: supported, slower (proven on M2 Ultra; other chips expected, not proven)), the macOS version, the memory, FileVault and Remote Login. Below 36 GB it prints the same warning as `ragon server` (expect one short conversation at a time) and goes on; only a Mac that does not report its memory size is refused. Then it asks for your password once, for everything outside your home folder:

- the engine, checked against the release's signed checksums and unpacked root-owned under `/usr/local/lib/ragon`. The engine package is ad hoc signed in 0.9.10, not notarised by Apple;
- a hidden role account, `_ragon`, with no password and no shell, and its folder `/Library/Application Support/Ragon/node`;
- the model, about 22 GB, downloaded into that folder; a stopped download resumes when you run the install again (`--no-model` leaves it out);
- the node service: the LaunchDaemon `ai.dreamference.ragon-node`, run as `_ragon` and started at every boot, so the node comes back by itself after a restart. With FileVault on, it waits until someone unlocks the disk.
- the node's id, written once in `/Library/Application Support/Ragon/.config/dreamference/node-id` and kept when you install again, so the node announces itself on your local network; `--no-advertise` leaves it out and the node unannounced.

## On your local network

Once the node runs, the model listens on port 8000 on your local network, not only on the Mac itself, and the node announces itself there with Bonjour: `ragon` on your other computers finds it with no setup, or you name it as `http://<mac-name>.local:8000`. The node keeps checking its own model on the Mac itself.

!!! warning "Use a Mac node on a trusted network only"
    In 0.9.10 nothing stands in front of the model on a Mac node. Unlike a DGX Spark node it has no model gate: it does not check a sign-in or an API key, does not use HTTPS and does not count requests per user. It does not act on a network marked public either, so the port stays open there too. Run it only on a home or office network you trust. On any other network, stop the node (`sudo launchctl bootout system/ai.dreamference.ragon-node`) or turn the macOS firewall on with incoming connections blocked, and install with `--no-advertise` so other computers are not told the node is there.

## What works in 0.9.10

- **Native Metal serving (`ragon-serve`)**: runs directly on the Mac's GPU through Metal with speculative decoding and the sparse drafter head — no container runtime or virtual machine.
- **Q4 projections by default**: 4-bit quantized projections are the Mac default (`131 tok/s` short writing on M5 Max on build `dfa377f5`; `103.1 tok/s` vs `77.7 tok/s` with FP8 projections in the projection comparison, with paired quality parity at `28/39` vs `26/39`). Set `RAGON_METAL_PROJ=fp8` in the server environment to run FP8 projections instead.
- **Neural Engine on by default**: Apple's Neural Engine assists long-prompt prefill alongside the GPU (paired quality check `28/39`), with Neural Engine slices compiled at model load (`65.00 s` first token on a 32K prompt on M5 Pro vs `79.28 s` before load-time slice compilation). Set `RAGON_METAL_ANE=0` to run on the GPU alone.
- **Same node services**: the terminal agent (`ragon`), the web UI (`ragon web`), the desktop app, `ragon server start|stop|status` and node discovery work like on any Ragon node (there is no egress audit on a Mac in 0.9.10, see below). Other computers connect the same way: [Using a DGX Spark from another computer](connect.md).
- **Image input**: arrives in **0.9.11**. In 0.9.10 a Mac node answers any request containing an image with a clear HTTP 400 refusal (`"images are not supported on the Metal backend"`); text requests are unaffected.
- **Serving pressure gates and default session sizing**: the 64 GB entry-tier and 128 GB full-tier serving pressure gates passed on build `dfa377f5` (`503 host_memory_low` with `Retry-After: 5` below the host memory floor, zero swap growth above the ballast-only control, and clean recovery once pressure clears). At the bare default start, an M5 Pro with 64 GB runs two 131K-token sessions (keeping 16 GiB free and leaving the Neural Engine split off so both sessions fit), while an M5 Max with 128 GB runs four sessions with the Neural Engine split on.
- **Structured JSON output**: structured output is off by default on the Mac in 0.9.10; speed is the same with it on (measured equal within noise), and the speed tables below were measured with it on.

## What a Mac node does not do in 0.9.10

- **No image input.** A request with an image attachment is refused (`HTTP 400`); send text and code only, or use a DGX Spark node for images. Image input on a Mac node arrives in **0.9.11**.
- **No egress audit.** `ragon audit egress` cannot check a Mac node: the audit exists for Linux (strace) and Windows only, and the installer skips it and says so. A Mac node therefore has no machine-checked proof that it opens no outside connection. A macOS audit is planned for **0.9.11**.

- **No model gate.** The node does not check sign-ins or API keys and does not use HTTPS: use it on a trusted network only (see [On your local network](#on-your-local-network)).
- **Model serving, and jobs.** Pairing, model sync, Night Shift, search, voice and the forge do not run on a Mac node in 0.9.10; other computers use its model. Jobs run from 0.9.11: the node supervisor starts each job in its own process group under a Seatbelt sandbox profile, with a memory cap and a time limit.

The first two are recorded as "not in 0.9.10 scope" by the Mac node's acceptance gate, not as passed checks.

## Slower mode on older Apple silicon {#slower-mode}

On Apple silicon older than the M5 (M1 to M4) the engine runs its slower path, because those chips lack the matrix units its fast path uses (proven on M2 Ultra; other chips expected, not proven): the same model and the same weights, with answers coming more slowly than on an M5. On that class the context is capped at 64K tokens (the largest size that keeps the whole timing table within its bar; 128K is not offered there), and Ragon labels such a node **Older-Mac mode**.

The node runs in one of four modes, set when it is installed:

| Mode | What it does |
| --- | --- |
| `standard` | Serves the memory's recipe: as many conversations at once as its tier plans (two from 64 GB) and its full context. |
| `older` | `standard` with the context capped at **64K tokens**. |
| `slower` | `older`, serving **one conversation at a time**: a second conversation waits for the first instead of sharing the GPU with it, so each answer comes at the speed of one conversation. |
| `slower-fp8` | `slower`, with the projection weights kept in FP8 as shipped (`RAGON_METAL_PROJ=fp8`) instead of the Mac's 4-bit format. |

The release decides which mode the installer gives older chips (in this release: `older`); an M5 always installs `standard`. To choose the mode yourself, set `RAGON_MAC_MODE` for the installer; the node keeps it until you install again:

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | RAGON_MAC_MODE=slower bash -s -- --role node
```

`ragon server run|install|start` read the same variable (`standard`, `older` or `slower`) when you run the node by hand.

What you see:

- **The installer** prints `⚠️  Older-Mac mode: this Mac is older Apple silicon, so conversations are limited to 64K tokens of context (older)` in its checks (the `slower` modes add ", and it serves one conversation at a time (a second one waits for the first)"), and names the mode in the node daemon's line.
- **`ragon`** on any computer that uses the node prints, when a session starts: `Older-Mac mode: the node's Mac is older Apple silicon, so conversations are limited to 64K tokens of context and answers come more slowly than on an M5.` (the cap is the engine's reported `max_model_len`, else `context_length`, in its `/model_info`; in the `slower` mode the line continues ", and it serves one conversation at a time (a second one waits for the first)."). The label comes from what the node's engine reports it runs (`gpu_path` `fallback` in its `/model_info`), never from the chip's name, so an engine that does not report it shows no label.
- **`ragon web` and the desktop app** show the same label beside the node's name ("Older-Mac mode: 64K context", with ", one conversation at a time" in the `slower` modes; the full sentence on hover), from the file the launcher leaves once it has asked the node (the app reads it after the server has answered, and drops the last start's label first); nothing is shown on a node that does not report it.

## Older Macs: what is measured {#older-mac-quality}

Which Macs are at the full bar, and which are supported with the numbers shown here:

| Mac | Status in 0.9.11 |
| --- | --- |
| **M5 class** (M5 Max and M5 Pro, 64 GB or more) | At the full bar. The engine's fast path runs; the reference arm of the older-Mac comparison was measured on an M5 Pro. |
| **M2 Ultra** (the engine's fallback path, [slower mode](#slower-mode)) | Supported with the measured numbers below. Whether its answers are as good as the M5's is decided by the comparison described next; the table shows what that comparison measured, not a promise. |
| Other pre-M5 chips (M1 to M4) with at least 48 GB | Admitted on the same fallback path; expected, not proven. No quality figure is claimed for them. |

### The method, in plain words

- **Task set:** the same 39 coding tasks from the SWE-bench Verified benchmark on both Macs, one fixed list, run through the same Ragon agent (the 0.9.9.2 launcher), with the same two tool arms (the shell-function tool arm and the patch-tool-off arm) and the same time limit per task (60 minutes).
- **What is compared:** the same engine build serves the model on both Macs with the same settings (196,608 tokens of context, two sessions, the sparse drafter head, greedy decoding with no temperature). The only difference is the Mac: an M2 Ultra on its fallback path against an M5 Pro on the fast path. Each task is graded by the benchmark's own tests.
- **How many runs:** a round is one full pass over the 39 tasks, and counts only if the run ended with exit code 0 and all 39 tasks were graded. Round *k* on one Mac is paired with round *k* on the other. A pair is thrown out if the number of tasks that hit the time limit differs by 2 or more between the two Macs, because that measures speed, not quality. At least 2 valid pairs are needed for a verdict; with fewer the result is INVALID.
- **What "equal" means:** the M2 Ultra's **mean** number of resolved tasks over the valid pairs is compared with the M5's **minimum**. **Equal** means the mean is at least that minimum; **not equal** means it is 3 or more tasks below; anything between is **inconclusive**. The rule was written before the first round. Tasks that flip between resolved and not resolved, and the time-limit counts, are reported beside it.

### The numbers

Every cell comes from the final result line of a finished night; a cell reads `TBD (night N)` until that night has produced one.

| Measure | M5 Pro (reference, fast path) | M2 Ultra (fallback path) |
| --- | --- | --- |
| Valid pairs | TBD (night N) | TBD (night N) |
| Resolved tasks of 39, per round | TBD (night N) | TBD (night N) |
| Mean resolved (M2 Ultra) against minimum resolved (M5 Pro) | TBD (night N) | TBD (night N) |
| Tasks that hit the time limit | TBD (night N) | TBD (night N) |
| Verdict (equal, inconclusive, not equal, invalid) | TBD (night N) | TBD (night N) |

Older Macs are supported with the numbers above shown as measured, and with the speed difference described under [slower mode](#slower-mode): answers on an M2 Ultra come more slowly than on an M5.

## Where it is slower today

The tables below show every row; in short:

- **M5 Max (128 GB):** Ragon loses to Splash on model load and first start (`20.4 s` against `8.92 s`), reading a prompt (2K `-20 %`, 32K `-7 %`, 100K `-8 %`), the first token (2K `-24 %`, 32K `-7 %`, 100K `-9 %`), short writing (`-18 %`), writing after a 2K prompt (`-50 %`) and after a 100K prompt (`-35 %`), four short streams in total (`-69 %`), four 4K streams in total (`-20 %` against default, `-26 %` against matched), and every memory row (idle footprint `51 GB` against `20.4 GB`). It wins the second turn (32K `+23 %`, 100K `+39 %`) and the first token of four 4K streams (`+25 %`); writing after a 32K prompt is a win against Splash's default mode (`+25 %`) and level against matched, and the first token of four short streams is level.
- **M5 Pro (64 GB default):** Ragon loses to Splash on every reading, first-token and writing row except the second turn and the 32K replay (the table lists each figure), on four short streams in total (`-68 %`), and on idle memory; the second turn, the 32K replay, the wired peak of a 100K second turn and the first token of four 4K streams are wins.
- **Greedy vs sampled decoding:** the table's rows are greedy (temperature `0`). Coding agent turns sample at the server's default temperature, where the tree-drafting speed-up does not run; the sampled row (`S8s`) is a marked slot until it is measured on both chips.
- **Structured output and default session sizing:** structured output is off by default on the Mac in 0.9.10, and speed is the same with it on (measured equal within noise); the table was measured with it on. On the M5 Pro at 64 GB the default start runs two sessions and leaves the Neural Engine split off; the M5 Max runs four sessions with the split on.

## Measured: Ragon against Splash

Same Mac, same prompts, 400 generated tokens, median of 3 repetitions, against Splash in both its default and matched modes (version and model listed under each chip). Units: tokens per second (`tok/s`, higher is better), seconds (`s`, lower is better), or memory (`GiB` / `GB`, lower is better). Every row is **greedy (temperature 0)** unless marked `sampled`.

<!-- mac-speed:begin -->

<style>.mac-speed-wrap table:not([class]) :is(th,td){overflow-wrap:normal;word-break:normal}.mac-speed-wrap table:not([class]) :is(th,td):nth-child(n+2){white-space:nowrap}</style>

#### M5 Max

Splash 1.7.4; default mode: unsloth/Qwen3.8-27B-GGUF UD-Q4_K_M, matched mode: the Ragon checkpoint run through Splash. Ragon: build dfa377f5. Structured output is off by default on the Mac in 0.9.10; these numbers were measured with it on, and speed is the same with it on (measured equal within noise). Median of 3 repetitions (the Splash cells are copied from the same chip's Splash run).

<div class="mac-speed-wrap" style="overflow-x:auto" markdown="1">

| Row | Mode | Unit | Ragon | Splash (default) | Splash (matched) | Against default | Against matched |
| --- | --- | --- | --- | --- | --- | --- | --- |
| S1 Load | greedy (temperature 0) | s | 20.4 | 8.92 | 6.99 | LOSS (-129 %) | LOSS (-192 %) |
| S2 First start | greedy (temperature 0) | s | 20.4 | 8.91 | 6.99 | LOSS (-129 %) | LOSS (-192 %) |
| S3 Read a 2K-token prompt | greedy (temperature 0) | tok/s | 1027 | 1278 | 1287 | LOSS (-20 %) | LOSS (-20 %) |
| S4 First token after a 2K prompt | greedy (temperature 0) | s | 2 | 1.61 | 1.6 | LOSS (-24 %) | LOSS (-25 %) |
| S5 Read a 32K-token prompt | greedy (temperature 0) | tok/s | 1064 | 1144 | 1119 | LOSS (-7 %) | LEVEL (-5 %) |
| S5t First token after a 32K prompt | greedy (temperature 0) | s | 30.4 | 28.3 | 28.9 | LOSS (-7 %) | LOSS (-5 %) |
| S6 Read a 100K-token prompt | greedy (temperature 0) | tok/s | 813 | 884 | 814 | LOSS (-8 %) | LEVEL (-0 %) |
| S6t First token after a 100K prompt | greedy (temperature 0) | s | 123 | 113 | 123 | LOSS (-9 %) | LEVEL (+0 %) |
| S7 Write after a 2K prompt | greedy (temperature 0) | tok/s | 84.5 | 170 | 127 | LOSS (-50 %) | LOSS (-33 %) |
| S8 Write a short answer | greedy (temperature 0) | tok/s | 131 | 159 | 150 | LOSS (-18 %) | LOSS (-13 %) |
| S8s Write a short answer, sampled (server default temperature) | sampled | tok/s | pending | pending | pending | n/a | n/a |
| S9a Write after a 32K prompt | greedy (temperature 0) | tok/s | 128 | 102 | 126 | WIN (+25 %) | LEVEL (+2 %) |
| S9b Write after a 100K prompt | greedy (temperature 0) | tok/s | 143 | 219 | 166 | LOSS (-35 %) | LOSS (-14 %) |
| S10 32K replay, first token | greedy (temperature 0) | s | 0.077 | 0.073 | 0.08 | LOSS (-5 %) | LEVEL (+4 %) |
| S11a Second turn 32K, first token | greedy (temperature 0) | s | 0.122 | 0.159 | 0.618 | WIN (+23 %) | WIN (+80 %) |
| S11b Second turn 100K, first token | greedy (temperature 0) | s | 0.12 | 0.197 | 0.242 | WIN (+39 %) | WIN (+50 %) |
| S12 Four 4K streams, total write | greedy (temperature 0) | tok/s | 59.4 | 74.1 | 80.3 | LOSS (-20 %) | LOSS (-26 %) |
| S13 Four short streams, total write | greedy (temperature 0) | tok/s | 116 | 374 | 348 | LOSS (-69 %) | LOSS (-67 %) |
| S13t Four short streams, first token | greedy (temperature 0) | s | 0.407 | 0.419 | 0.413 | LEVEL (+3 %) | LEVEL (+1 %) |
| S14 Four 4K streams, first token | greedy (temperature 0) | s | 9.02 | 12 | 12.7 | WIN (+25 %) | WIN (+29 %) |
| S15a Wired idle | greedy (temperature 0) | GiB | 57.4 | 21.4 | 24.5 | LOSS (-168 %) | LOSS (-134 %) |
| S15b Footprint after 100K | greedy (temperature 0) | GB | 53 | 33.3 | 51.4 | LOSS (-59 %) | LEVEL (-3 %) |
| S15c Wired peak, 100K second turn | greedy (temperature 0) | GiB | 64.4 | 53.3 | 90.5 | LOSS (-21 %) | WIN (+29 %) |
| S16 Footprint idle | greedy (temperature 0) | GB | 51 | 20.4 | 23.5 | LOSS (-150 %) | LOSS (-117 %) |
| S17 Footprint after 32K | greedy (temperature 0) | GB | 52 | 24.3 | 31.4 | LOSS (-114 %) | LOSS (-66 %) |
| S18 Wired peak at 32K | greedy (temperature 0) | GiB | 59 | 25.5 | 33.5 | LOSS (-131 %) | LOSS (-76 %) |
| S19 Wired peak at 100K | greedy (temperature 0) | GiB | 62.4 | 35.3 | 53.2 | LOSS (-77 %) | LOSS (-17 %) |

</div>

**Losses against Splash default:** S1 Load (-129 %); S2 First start (-129 %); S3 Read a 2K-token prompt (-20 %); S4 First token after a 2K prompt (-24 %); S5 Read a 32K-token prompt (-7 %); S5t First token after a 32K prompt (-7 %); S6 Read a 100K-token prompt (-8 %); S6t First token after a 100K prompt (-9 %); S7 Write after a 2K prompt (-50 %); S8 Write a short answer (-18 %); S9b Write after a 100K prompt (-35 %); S10 32K replay, first token (-5 %); S12 Four 4K streams, total write (-20 %); S13 Four short streams, total write (-69 %); S15a Wired idle (-168 %); S15b Footprint after 100K (-59 %); S15c Wired peak, 100K second turn (-21 %); S16 Footprint idle (-150 %); S17 Footprint after 32K (-114 %); S18 Wired peak at 32K (-131 %); S19 Wired peak at 100K (-77 %).

**Losses against Splash matched:** S1 Load (-192 %); S2 First start (-192 %); S3 Read a 2K-token prompt (-20 %); S4 First token after a 2K prompt (-25 %); S5t First token after a 32K prompt (-5 %); S7 Write after a 2K prompt (-33 %); S8 Write a short answer (-13 %); S9b Write after a 100K prompt (-14 %); S12 Four 4K streams, total write (-26 %); S13 Four short streams, total write (-67 %); S15a Wired idle (-134 %); S16 Footprint idle (-117 %); S17 Footprint after 32K (-66 %); S18 Wired peak at 32K (-76 %); S19 Wired peak at 100K (-17 %).

#### M5 Pro

Splash 1.7.4; default mode: unsloth/Qwen3.8-27B-GGUF UD-Q4_K_M, matched mode: the Ragon checkpoint run through Splash. Ragon: build dfa377f5. Structured output is off by default on the Mac in 0.9.10; these numbers were measured with it on, and speed is the same with it on (measured equal within noise). Median of 3 repetitions (the Splash cells are copied from the same chip's Splash run).

<div class="mac-speed-wrap" style="overflow-x:auto" markdown="1">

| Row | Mode | Unit | Ragon | Splash (default) | Splash (matched) | Against default | Against matched |
| --- | --- | --- | --- | --- | --- | --- | --- |
| S1 Load | greedy (temperature 0) | s | not measured | 11 | 11.6 | n/a | n/a |
| S2 First start | greedy (temperature 0) | s | not measured | 13 | 13.5 | n/a | n/a |
| S3 Read a 2K-token prompt | greedy (temperature 0) | tok/s | 489.2 | 775 | 655 | LOSS (-37 %) | LOSS (-25 %) |
| S4 First token after a 2K prompt | greedy (temperature 0) | s | 4.209 | 2.66 | 3.15 | LOSS (-58 %) | LOSS (-34 %) |
| S5 Read a 32K-token prompt | greedy (temperature 0) | tok/s | 451.7 | 651 | 610 | LOSS (-31 %) | LOSS (-26 %) |
| S5t First token after a 32K prompt | greedy (temperature 0) | s | 71.65 | 49.7 | 53.1 | LOSS (-44 %) | LOSS (-35 %) |
| S6 Read a 100K-token prompt | greedy (temperature 0) | tok/s | 340 | 489 | 436 | LOSS (-30 %) | LOSS (-22 %) |
| S6t First token after a 100K prompt | greedy (temperature 0) | s | 294.1 | 205 | 229 | LOSS (-43 %) | LOSS (-28 %) |
| S7 Write after a 2K prompt | greedy (temperature 0) | tok/s | 43.08 | 58.3 | 70.5 | LOSS (-26 %) | LOSS (-39 %) |
| S8 Write a short answer | greedy (temperature 0) | tok/s | 71.15 | 89.1 | 78.6 | LOSS (-20 %) | LOSS (-9 %) |
| S8s Write a short answer, sampled (server default temperature) | sampled | tok/s | pending | 89.2 | pending | n/a | n/a |
| S9a Write after a 32K prompt | greedy (temperature 0) | tok/s | 70.56 | 78.6 | 64.8 | LOSS (-10 %) | WIN (+9 %) |
| S9b Write after a 100K prompt | greedy (temperature 0) | tok/s | 74.55 | 119 | 90.7 | LOSS (-37 %) | LOSS (-18 %) |
| S10 32K replay, first token | greedy (temperature 0) | s | 0.003† | 0.113 | 0.125 | WIN (+97 %) | WIN (+98 %) |
| S11a Second turn 32K, first token | greedy (temperature 0) | s | 0.183† | 0.197 | 0.209 | WIN (+7 %) | WIN (+12 %) |
| S11b Second turn 100K, first token | greedy (temperature 0) | s | 0.231† | 0.299 | 0.324 | WIN (+23 %) | WIN (+29 %) |
| S12 Four 4K streams, total write | greedy (temperature 0) | tok/s | 31.39† | 40.6 | 39.2 | LOSS (-23 %) | LOSS (-20 %) |
| S13 Four short streams, total write | greedy (temperature 0) | tok/s | 63.72† | 198 | 176 | LOSS (-68 %) | LOSS (-64 %) |
| S13t Four short streams, first token | greedy (temperature 0) | s | 0.78† | 0.791 | 0.694 | LEVEL (+1 %) | LOSS (-12 %) |
| S14 Four 4K streams, first token | greedy (temperature 0) | s | 17.6† | 20.2 | 21.6 | WIN (+13 %) | WIN (+19 %) |
| S15a Wired idle | greedy (temperature 0) | GiB | 40.22 | 21.1 | 24.2 | LOSS (-91 %) | LOSS (-66 %) |
| S15b Footprint after 100K | greedy (temperature 0) | GB | not measured | 33.4 | 50.4 | n/a | n/a |
| S15c Wired peak, 100K second turn | greedy (temperature 0) | GiB | 38.26† | 52.2 | 52.3 | WIN (+27 %) | WIN (+27 %) |
| S16 Footprint idle | greedy (temperature 0) | GB | 35 | 20.4 | 23.6 | LOSS (-72 %) | LOSS (-48 %) |
| S17 Footprint after 32K | greedy (temperature 0) | GB | not measured | 24.4 | 31.4 | n/a | n/a |
| S18 Wired peak at 32K | greedy (temperature 0) | GiB | 41.05 | 25.1 | 33.1 | LOSS (-64 %) | LOSS (-24 %) |
| S19 Wired peak at 100K | greedy (temperature 0) | GiB | 41.05 | 35 | 52.2 | LOSS (-17 %) | WIN (+21 %) |

</div>

† Rows measured on build f797cfb5 (the spot run on the build above did not repeat them).

**Losses against Splash default:** S3 Read a 2K-token prompt (-37 %); S4 First token after a 2K prompt (-58 %); S5 Read a 32K-token prompt (-31 %); S5t First token after a 32K prompt (-44 %); S6 Read a 100K-token prompt (-30 %); S6t First token after a 100K prompt (-43 %); S7 Write after a 2K prompt (-26 %); S8 Write a short answer (-20 %); S9a Write after a 32K prompt (-10 %); S9b Write after a 100K prompt (-37 %); S12 Four 4K streams, total write (-23 %); S13 Four short streams, total write (-68 %); S15a Wired idle (-91 %); S16 Footprint idle (-72 %); S18 Wired peak at 32K (-64 %); S19 Wired peak at 100K (-17 %).

**Losses against Splash matched:** S3 Read a 2K-token prompt (-25 %); S4 First token after a 2K prompt (-34 %); S5 Read a 32K-token prompt (-26 %); S5t First token after a 32K prompt (-35 %); S6 Read a 100K-token prompt (-22 %); S6t First token after a 100K prompt (-28 %); S7 Write after a 2K prompt (-39 %); S8 Write a short answer (-9 %); S9b Write after a 100K prompt (-18 %); S12 Four 4K streams, total write (-20 %); S13 Four short streams, total write (-64 %); S13t Four short streams, first token (-12 %); S15a Wired idle (-66 %); S16 Footprint idle (-48 %); S18 Wired peak at 32K (-24 %).

<!-- mac-speed:end -->

The machine-readable rows are in [`speed-mac.json`](../speed-mac.json). To run the benchmark harness on your own Mac, see [Run the benchmarks yourself](../run-benchmarks.md).

## Troubleshooting {#troubleshooting}

### A Mac with 32 GiB starts small, with a warning

A Mac below 36 GB is not refused: the installer and `ragon server` print the small-memory warning, and `ragon-serve` starts one session at a context that fits alongside macOS (expect one short conversation at a time, and requests answered `503` while other apps use memory). It exits with status `3` and one plain sentence only when even that does not fit, for example while other apps hold the memory for the whole start wait, or when you ask for more sessions or context than the memory holds. For everyday use, use such a Mac as a client connected to a 64 GB+ node ([Installation](../get-started/installation.md#install-macos)).

### An image request fails with an HTTP 400 error

In 0.9.10 the Metal backend serves text requests only and refuses image attachments with an HTTP 400 error (`"images are not supported on the Metal backend"`). Image input on Apple silicon arrives in the 0.9.11 release.

### Check or restart the local model server

```bash
ragon server status
ragon server start
```

There is no egress audit on a Mac in 0.9.10: `ragon audit egress` is the Windows audit, and the Linux one traces with strace. A macOS audit is planned for 0.9.11.

## Related pages

- [System requirements](../get-started/system-requirements.md)
- [Will it run on your machine?](../get-started/will-it-run.md)
- [Installation](../get-started/installation.md)
- [Node troubleshooting](troubleshooting.md)
