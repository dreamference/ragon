# Ragon on NVIDIA RTX nodes: Windows first, Linux beside it

**Status:** proposed 2026-12-07 for 0.9.11; nothing built, no RTX box enrolled. The owner's answers of 2026-12-07 and 2026-12-08 are in §0 and folded into the text; no open point is left in this document; when the 5090 desktop and the Arm laptop are bought is open with the owner (RELEASE_0911_PLAN question Q133). Two points carry the lead's default, which the owner may veto: Q85 (one Windows CUDA build job), which had no answer in that round, and the Linux sidecars' speech-to-text on the CPU (§7), which applies the owner's Windows answer Q64 to Linux.
**Builds on:** [DREAMFERENCE_WINDOWS_NODE](./DREAMFERENCE_WINDOWS_NODE.md) (the Windows node: supervisor service, Job Object, installer, gate G1 to G20; §12 "NVIDIA second"), [DREAMFERENCE_RAGON_WINDOWS_ARM](./DREAMFERENCE_RAGON_WINDOWS_ARM.md) (the Windows on Arm client, the RTX Spark machines, host safety on Windows §9), [DREAMFERENCE_PLATFORM_QUALITY](./DREAMFERENCE_PLATFORM_QUALITY.md) (same quality, not same results), [DREAMFERENCE_RAGON_NODE_SIDECARS](./DREAMFERENCE_RAGON_NODE_SIDECARS.md) (sidecars on Windows and macOS nodes), [DREAMFERENCE_RELEASE_0911_PLAN](./DREAMFERENCE_RELEASE_0911_PLAN.md) (where these rows sit in the release).

Figures carry a tag: **[P]** published by the vendor, **[E]** an estimate from arithmetic, **[M]** measured (none yet: there is no box).

---

## 0. Decisions

### 0.1 The owner's answers (2026-12-07)

| # | Decision | What it means here |
|---|---|---|
| Scope | **0.9.11 supports Windows nodes with NVIDIA RTX GPUs** ("0.9.11 needs support for windows rtx boxes"). | A new node platform beside DGX Spark, Linux on AMD, Windows on AMD and macOS. |
| RTX-a | **The RTX 5090 (32 GB) first; other cards later.** | One discrete card class is gated in 0.9.11 (§2). Every other card is refused with a reason. |
| RTX-b | **A dedicated Windows RTX box is bought for the fleet**; a shortlist comes first; nothing is bought without the owner's word. | The gate box does not exist yet (§10). |
| RTX-c | **On Windows the engine is native Windows with CUDA, no WSL2.** | `ragon-serve` is built for `x86_64-pc-windows-msvc` (and `aarch64-pc-windows-msvc`, §0.1 RTX-e) with the CUDA toolkit (§3). |
| RTX-d | **Linux RTX nodes ship in the same release.** | A Linux x64 build of the same engine for the same card (§3.3). |
| RTX-e | **The Arm laptop on NVIDIA's Windows chip (shared memory, Windows on Arm) is a second supported Windows RTX box in 0.9.11**; the desktop RTX 5090 stays the first target and the release bar. | Two Windows RTX classes: discrete x64 and unified Arm (§2). Each needs its own test box. |
| RTX-f | **Linux RTX cards: the 5090 only, as on Windows.** | §2. |
| RTX-g | **On a 32 GB card: the main model in a smaller packing, with a shorter context.** | §4. |
| Q76 | **The Arm laptop is supported at 128 GB and also at 64 GB; the 64 GB laptop runs the 32 GB card's packing.** | §4. |
| Q77 | **The Google Cloud card is a supported Linux RTX platform too: a second card class with its own gate**, on a machine paid from the cloud credit included in the owner's Google subscription, no other rental. | §2 (class L-RTX-G), §10. |
| Q81 | **The 5090 work waits for its box; no rented 5090.** CUDA work for the Google Cloud card may start now, within that credit. | §10, §12. |
| Q122, Q100, Q98 | **The Google Cloud card is the RTX PRO 6000 of a G4 machine, serving the DGX Spark's default model; Linux RTX is tested on Ubuntu 24.04 and 26.04; the release notes carry the measured speeds of every platform.** | §2, §5.1, §8, §10. |
| Q73, Q74, Q75, Q78 | **As recommended:** the existing 4-bit checkpoint with the drafter retrained for it; the DGX Spark quality bar (no drop of 3 points or more, p < 0.05); speed measured and published in 0.9.11, the bar set from the first measurement for 1.0; everything a Windows AMD node offers. | §4, §8, §6. |
| Coordinator defaults, owner may veto | Q79: one Windows installer that detects the GPU. Q80: full support, no preview label; the release waits for the box. | §7, §10. |
| 12-08 | **Linux RTX by a dual boot of the Windows 5090 desktop** (owner, 2026-12-08). **The hardware:** the owner wants the RTX 5090 desktop and an Arm laptop on NVIDIA's Windows chip (a Surface, at 128 GB if that size exists), offers first, each purchase on the owner's word. **The 5090 desktop: not yet** (owner answer C-20 of 2026-12-08): the 5090 work waits; only the Google Cloud machine moves now. | §10 steps 1 and 3; every row whose box is the 5090 box waits; 0.9.11 waits with them (Q3, Q95). |
| Q3 | **If a feature is late, the date moves, the scope stays.** | RTX is not dropped to a later release if its box arrives late; 0.9.11 waits (§10; owner answer Q95 of 2026-12-07: a late platform never ships after the rest). |

### 0.2 Rules that bind from earlier decisions

- One served model across platforms, the same quality bar, each platform's own arithmetic (PLATFORM_QUALITY P1). Tokens and logits need not match DGX Spark's; greedy decoding on one platform must match itself.
- The model server is `ragon-serve`, never llama.cpp or a second engine family (Windows node decision of 2026-11-06).
- Engine rows run on the strongest model only, with a quality night for every change that changes output (engine rules of the fleet).
- A node runs unattended: back after a reboot or a power cut with nobody signed in (WINDOWS_NODE §1.1).
- On Windows the engine is native and the sidecars and the forge run in the Ragon WSL2 distribution, as on Windows AMD (owner Q117 of 2026-11-10, which replaced WN2's native route; `docs/dev/windows-engine-phase1.md`). RTX-c's "no WSL2" is about the engine.

---

## 1. Scope

### 1.1 Goals

- **R1.** A Windows 11 x64 PC with one RTX 5090 installed with `install.ps1 -Role node` serves the default model through `ragon-serve` and does what a Windows AMD node does for its clients (§6).
- **R2.** A Linux x64 PC with one RTX 5090 installed with `install.sh` as a node does what a Linux on AMD node does.
- **R3.** An Arm laptop on NVIDIA's Windows chip installed with `install.ps1 -Role node` serves the default model with the DGX Spark's model entry at 128 GB, and the 32 GB card's packing at 64 GB (owner answer Q76 of 2026-12-07).
- **R4.** Every other NVIDIA GPU is refused at install and at `server start` with one plain sentence naming the card, the reason and the supported list. Nothing is half-served.
- **R5.** The quality bar is PLATFORM_QUALITY's: same quality, not same results (§8).
- **R6.** Speed is measured and published in the benchmark table, plainly (owner answer Q75 of 2026-12-07: no speed gate in 0.9.11; the 1.0 bar is set from the first measurement).

### 1.2 Out of scope for 0.9.11

- Cards other than the RTX 5090 card (RTX 4090 and older have no FP4 tensor cores; RTX 5080 and smaller have 16 GB or less; workstation cards come later, RTX-a). The one exception is the Google Cloud card class L-RTX-G (§2), by the owner's answer Q77.
- Two or more GPUs in one node; NVLink; a card used for display and engine at once beyond what §5.2 allows.
- WSL2 or Docker for the engine on Windows (RTX-c); Docker Desktop for anything.
- A second model or a model for less than 32 GB.
- Training or adapter fine-tuning on the node (the training PC is a separate matter, decided 2026-11-10).
- Serving LoRA adapters on an RTX node (as on Windows AMD: later).
- The SWE-bench harness on Windows (it stays on DGX Spark; an RTX node may only serve a night run from a DGX Spark harness, as Windows AMD's G20).

---

## 2. The hardware classes

| Class | Machine | GPU memory | Arch | CUDA target | State in 0.9.11 |
|---|---|---|---|---|---|
| **W-RTX-D** | Windows 11 Pro x64 desktop, one GeForce RTX 5090 | 32 GB GDDR7, about 1.8 TB/s **[P]** | Blackwell, compute capability 12.0 | `sm_120a`, `x86_64-pc-windows-msvc` | First target and release bar (RTX-e) |
| **L-RTX-D** | Linux x64 desktop (owner answer Q100 of 2026-12-07: tested on Ubuntu 24.04 and 26.04, with the distribution's NVIDIA driver), one RTX 5090 | 32 GB GDDR7 | same | `sm_120a`, `x86_64-unknown-linux-gnu` | Same release (RTX-d) |
| **W-RTX-A** | Windows 11 on Arm laptop or small desktop on NVIDIA's Windows chip | shared LPDDR5X, up to 128 GB, about 300 GB/s **[P]** (WINDOWS_ARM §1.1) | Blackwell iGPU, the DGX Spark's die | `sm_121a`, `aarch64-pc-windows-msvc` | Second Windows RTX box (RTX-e) |
| **L-RTX-G** | A Google Cloud G4 machine with one RTX PRO 6000 (Blackwell) card, Linux x64 (owner answer Q122 of 2026-12-07) | 96 GB GDDR7, the card's published size, confirmed by RTX18's detection | Blackwell, compute capability 12.0, confirmed by RTX18 | `sm_120a`, `x86_64-unknown-linux-gnu` | Second Linux RTX card class with its own gate (owner answer Q77) |
| Refused | Every other NVIDIA GPU, a 5090 with less than the minimum driver, a second GPU | – | – | – | Install and `server start` say why (R4) |

**Requirements.**

- **H1.** Detection reads the adapter from DXGI on Windows and from NVML on Linux (PCI device id, memory size, driver version), never from the marketing name alone. A test feeds recorded adapter answers for each class and for three refused cards and checks the verdict and the sentence.
- **H2.** The minimum driver version is pinned in the model registry's platform entry, not in the installer's code. A test changes the pin and checks the installer's verdict follows.
- **H3.** A 5090 that also drives the desktop is supported; the engine's budget subtracts the memory the display holds at start (§5.2).

---

## 3. The engine path

### 3.1 One engine, three builds

`ragon-serve`'s CUDA backend, the one that serves DGX Spark, is built for three new targets. The kernels are the same source; what differs is the architecture flag, the host compiler, and the memory model (§5).

| Build | Host compiler | Ships as |
|---|---|---|
| Windows x64, `sm_120a` | MSVC, the CUDA toolkit for Windows x64 | `ragon-engine-<version>-windows-x64-cuda.zip` |
| Windows Arm64, `sm_121a` | MSVC Arm64, the CUDA toolkit for Windows on Arm (WINDOWS_ARM §1.1) | `ragon-engine-<version>-windows-arm64-cuda.zip` |
| Linux x64, `sm_120a` | the build host's GCC | the engine image for `linux/amd64` with the `sm_120a` kernels, beside the DGX Spark image |

Lead default, no answer in the 12-07 round, owner may veto (question Q85): one source, both Windows targets built in the same CI job.

### 3.2 What has to change in the engine

- **E1. Architecture flags and dispatch.** The engine picks kernels by compute capability; 12.0 joins 12.1. Block-scaled FP4 matrix instructions exist on both **[P]**; tile sizes and the number of resident blocks differ because the 5090 has more multiprocessors and far more bandwidth. A test asserts that every kernel the 27B model uses has a `sm_120a` instance (a build-time table, no GPU).
- **E2. MSVC.** The engine's host code builds under MSVC (the Windows AMD node already made the host code portable; the CUDA host code is checked the same way). The first row is a toolchain probe that needs no GPU: does the Windows CUDA toolkit with MSVC accept every kernel, including the block-scaled ones (WINDOWS_NODE §12 point 2)?
- **E3. Discrete memory.** On a 5090 the weights, the drafter, the KV cache and the workspaces live in device memory allocated with `cudaMalloc`; nothing spills to host memory, nothing uses managed memory (WINDOWS_NODE §12 point 3). When the budget of §5 cannot hold the minimum context, `server start` refuses with a sentence; it never starts and fails later.
- **E4. The Arm laptop** uses the DGX Spark memory model (one pool, the GPU's share decided by the driver), with Windows' budgets in place of PSI (WINDOWS_ARM §9).
- **E5. Speed work** is engine work: decode and prefill tuned for `sm_120` on the strongest model, each output-changing change followed by a quality night (§8).

### 3.3 Linux RTX

The Linux build runs as DGX Spark's does: the engine image started by `ragon-admin server start`, the PSI watchdog in place (host safety on a discrete card protects host memory; device memory is bounded by E3). The registry gains a platform entry for `linux-x64-rtx5090`; the launch recipe is the DGX Spark recipe with the RTX tier's context and sessions (§4).

---

## 4. Which model at which memory size

| Class | GPU memory | Model | Context | Sessions |
|---|---|---|---|---|
| W-RTX-D, L-RTX-D | 32 GB | The main model in a smaller packing (RTX-g); owner answer Q73 of 2026-12-07: the all-NVFP4 Minima checkpoint already in the registry (`qwen3.8-27b-minima-nvfp4-dflash2`, opt-in on DGX Spark today) with the drafter retrained for it | Set from the first measurement: the largest context that leaves the minimum sessions room (§5.1) | at least 2 |
| W-RTX-A | 128 GB shared | The DGX Spark's default entry, unchanged | The DGX Spark's | The DGX Spark's |
| W-RTX-A | 64 GB shared | The 32 GB card's packing (owner answer Q76 of 2026-12-07) | The 32 GB tier's, longer where the measurement allows (M3) | at least 2 |
| W-RTX-A | under 64 GB | Refused | – | – |
| L-RTX-G | the cloud card's 96 GB | The DGX Spark's default model entry (owner answer Q122 of 2026-12-07) | Measured (M3) | Measured (M3) |
| any | under 32 GB | Refused (R4) | – | – |

**Requirements.**

- **M1.** The registry gains entries, never renames: one for the 32 GB tier, carrying its packing, its maximum context, its session count and its card list. The client reads the context from `/v1/models` as everywhere (the launcher's `max_model_len`), so nothing else in the client changes.
- **M2.** The fit card (`DREAMFERENCE_FIT_CARD.md`) lists the 5090 with its context and the words "shorter context than DGX Spark", and the Arm laptop at 128 GB as equal to DGX Spark.
- **M3.** The 32 GB tier's context and sessions are written into the registry only from a measurement on the gate box (§5.1), never from this table's arithmetic.

---

## 5. Memory on a discrete card

### 5.1 The budget, as arithmetic to be replaced by measurement

| Item | Size |
|---|---|
| Card | 32 GB **[P]** |
| Windows display and driver reserve when the card drives a screen | about 1 to 1.5 GB **[E]**; read at start from DXGI's local budget (Windows) or NVML (Linux) |
| Weights in the smaller packing | about 19 GB **[E]**, the Minima checkpoint's weight files; read from the checkpoint before RTX5 |
| Drafter | about 1 to 2 GB **[E]** |
| Workspaces, graphs | about 2 GB **[E]** |
| Left for the KV cache | about 7 to 9 GB **[E]** |

The context and session count follow from the last line and the model's KV cost per token, measured on the box (row RTX5). The table is the reason RTX-g says "shorter context".

### 5.2 Requirements

- **D1.** The budget is read at every `server start`: total minus what other processes hold minus a margin set in the registry; the engine sizes its KV pool from it and logs each line of §5.1 with its source.
- **D2.** A second process that takes device memory while the engine runs (a game, another CUDA program) makes the engine's allocations fail; the engine answers the running requests with an error, frees nothing it does not own, and the supervisor restarts it with a smaller pool once, then stops and says why. A test simulates the failure with an allocator stand-in.
- **D3.** Host memory: the engine's process sits in a Job Object (Windows) or the memory-capped scope (Linux) as on the other nodes; the cap is the host-memory need of a discrete-card engine (pinned buffers, the tokenizer, the HTTP server), measured, plus a margin.

---

## 6. What an RTX node offers

Owner answer Q78 of 2026-12-07: the same as a Windows AMD node (Windows RTX) or a Linux on AMD node (Linux RTX):

| Part | Windows RTX | Linux RTX |
|---|---|---|
| Model server | `ragon-serve.exe` native, supervised by the `RagonNode` service (WINDOWS_NODE §4.2) | the engine image, `ragon-admin server start` |
| Advertisement, pairing, jobs, model sync | as Windows AMD (WINDOWS_NODE §4.1) | as Linux nodes |
| Sidecars and forge | NODE_SIDECARS: in the Ragon WSL2 distribution as on Windows AMD; speech-to-text on the CPU, so the card's memory stays with the model (owner answer Q64 of 2026-12-07) | the Linux containers, speech-to-text on the CPU (lead default, owner may veto: owner answer Q64 for Windows applied to Linux) |
| Remote sessions, cloud tasks | as every node (REMOTE_SESSIONS; owner answer Q49 of 2026-12-07) | same |
| Automations, Night Shift | as every node (AUTOMATIONS; owner answer Q42 of 2026-12-07) | same |
| Web UI | `ragon web --lan` | same |

---

## 7. Install

### 7.1 Windows (`install.ps1 -Role node`)

Coordinator default, owner may veto, question Q79: the same installer as Windows AMD, one branch on the detected GPU.

1. **Check first, change nothing:** Windows build, the adapter (H1), the driver version (H2), the free device memory (D1), cable or Wi-Fi, power settings. Print the verdict and stop on a refusal.
2. Client steps as today.
3. Node assets: the engine zip for the architecture, SHA-256 against `SHA256SUMS`, unpacked under `%ProgramFiles%\Ragon`, not user-writable. The CUDA runtime libraries the engine needs ship inside the zip; the user installs nothing from NVIDIA beyond the display driver.
4. One elevation for the service, its account, the data folder and the firewall rules, exactly as Windows AMD.
5. The model: `ragon model pull` of the 32 GB tier's entry, or `sync-model` from another node.
6. `ragon audit egress` once; print the verdict.

**I1.** A dry run (`-WhatIf`) prints every step with nothing changed; a test runs it against recorded adapter answers for each class.
**I2.** An update (`ragon update`) over a running RTX node keeps the tier, restarts the service and rolls back on failure (WINDOWS_NODE G18).

### 7.2 Linux

`install.sh` detects an x64 host with a 5090 and a driver at or above the pin, pulls the `linux/amd64` engine image, and continues as for a Linux node. **I3.** The same dry run and recorded-answer tests as I1.

---

## 8. Quality and speed

### 8.1 Same quality, not same results

- **Q-1.** Greedy decoding on each RTX class: two runs byte-identical; speculative equal to non-speculative (WINDOWS_NODE G4's self-consistency part).
- **Q-2.** The quality night: the release's SWE-bench slices served by the RTX node from a DGX Spark harness, judged by PLATFORM_QUALITY's rule against the DGX Spark reference runs: no loss of 3 points or more with p < 0.05 pooled (owner answer Q74 of 2026-12-07: the same bar for the 32 GB tier despite its shorter context; tasks that need more context than the tier has are counted, not removed).
- **Q-3.** The engine's own server tests (images in, structured output, batches) pass on each class.
- **Q-4.** The tool-name and format checks of the quality gates (the wrong-tool-name rate among them) are within the DGX Spark band.

### 8.2 Speed

- **S-1.** Measured on each class with the same method as the other platforms (one stream, four streams, prompt reading at 32K), published in the benchmark table and the release notes (owner answer Q98 of 2026-12-07: the release notes carry the measured speeds of every platform).
- **S-2.** No speed gate in 0.9.11 (owner answer Q75 of 2026-12-07). For orientation only: decode on a 5090 is bandwidth-bound and the card has about six times the DGX Spark's bandwidth **[E]**, so it should be faster than DGX Spark at one stream; the Arm laptop has about the DGX Spark's bandwidth and should be close to it **[E]**.

---

## 9. The gate

"An RTX node works" means all of these pass on each class's gate box, in one run, on a fresh install, with a report. The ids follow WINDOWS_NODE §9; changes are named.

| # | Check | Pass |
|---|---|---|
| RG1 | Fresh install, then a reboot with nobody signed in | Service (Windows) or units (Linux) up; health within the limit |
| RG2 | Clients on the LAN find the node | mDNS from a Linux, a macOS and a Windows client |
| RG3 | Pairing | succeeds; a wrong key refused |
| RG4 | Greedy self-consistency | Q-1 |
| RG5 | The quality night | Q-2 |
| RG6 | A Work session from a client: a 32K turn with tools | completes; for the 32 GB tier, a turn longer than its context is refused or compacted exactly as on DGX Spark at its limit |
| RG7 | Engine server tests | Q-3 |
| RG8 | Jobs over the forced command | as WINDOWS_NODE G9 |
| RG9 | Model sync | as G10 |
| RG10 | Night Shift and an automation on the node | as G11 |
| RG11 | Sidecars and forge | NODE_SIDECARS' gate on this node |
| RG12 | Device-memory contention | D2: a second CUDA process takes memory; the engine restarts once with a smaller pool or stops with a sentence; the host stays responsive |
| RG13 | Host memory | the Job Object or scope cap trips on an injected leak; nothing else is killed |
| RG14 | Kill and power | restart after a kill; back unattended after a power cut |
| RG15 | Egress audit with everything running | exit 0 |
| RG16 | Update and rollback | I2 |
| RG17 | Soak | 8 hours under the agent-long load, zero failures (owner answer Q90 of 2026-12-07) |
| RG18 | Refusals | each refused card class from recorded answers, and one real refused card if the fleet has one |
| RG19 | Remote sessions | the remote-session conformance suite against this node (owner answer Q49 of 2026-12-07) |
| RG20 | Speed recorded | S-1 numbers in the report |

---

## 10. The hardware the fleet lacks, and the owner's steps

**No Windows RTX box and no Linux RTX box is enrolled in the fleet today.** The RTX 5090 PC bought on 2026-11-06 for drafter training has never appeared on the LAN; a fresh Windows box found on 2026-11-18 turned out to be a second AMD machine, not the 5090 PC. No Arm laptop on NVIDIA's Windows chip is in the fleet either.

Owner steps, in order:

1. **Choose the Windows RTX 5090 gate box** from the coordinator's shortlist (RTX-b) and buy it (wanted, but not yet: owner answer C-20 of 2026-12-08; the release date depends on when, RELEASE_0911_PLAN §2.5): Windows 11 Pro x64, one RTX 5090, 128 GB host memory (the owner's purchase order of 2026-11-06), a wired network port. Nothing is bought without the owner's word.
2. **Choose the Arm laptop** (RTX-e) from the same shortlist: 128 GB, and a 64 GB model if the owner wants that size gated on its own box (owner answer Q76 of 2026-12-07; the 64 GB laptop runs the 32 GB card's packing), Windows 11 on Arm, mains power with a wired adapter.
3. **Linux RTX:** the 5090 work waits for its box; nothing is rented (owner answer Q81 of 2026-12-07). The CUDA rows that need no 5090 start on the Google Cloud machine (step 4). The Linux 5090 gate runs on the Windows gate box as a dual boot from a second disk (owner, 2026-12-08), so no second Linux RTX box is bought; a Windows and a Linux gate run never overlap on that box.
4. **The Google Cloud card (L-RTX-G)** is a supported Linux RTX platform with its own gate (owner answer Q77 of 2026-12-07). Its machine runs on the cloud credit included in the owner's Google subscription and nothing else is rented (owner, 2026-12-07). **Owner step:** give the fleet access to that Google Cloud account and its credit. The machine is a G4 machine with one RTX PRO 6000 card serving the DGX Spark's default model (owner answer Q122 of 2026-12-07); the machine runs only while a row needs it and is stopped after, so the credit lasts.
5. **Enrol each box** with the one ssh-enable script the coordinator hands over (the same script as for the Windows AMD boxes): about 30 minutes at the machine.
6. Until a box passes its gate, RTX rows that need it wait; 0.9.11 waits with them (Q3; coordinator default, owner may veto, question Q80: full support, no preview label).

---

## 11. Platform table

| | DGX Spark | Linux AMD | Windows AMD | Windows RTX | macOS | Linux RTX |
|---|---|---|---|---|---|---|
| Engine backend | CUDA, `sm_121a` | HIP | HIP, native | CUDA, native, `sm_120a` (x64) and `sm_121a` (Arm) | Metal | CUDA, `sm_120a` |
| Model entry | default | default | default | 32 GB tier (desktop); default (Arm laptop, 128 GB) | default | 32 GB tier |
| Context | full | full | full | shorter on 32 GB | full | shorter |
| New in this spec | nothing | nothing | nothing | all of it | nothing | all of it |
| Gate box in the fleet | yes | yes | yes | **no** (§10) | yes | **no** (§10) |

The Google Cloud card class (L-RTX-G) is gated as a Linux RTX platform of its own: its model entry the DGX Spark's default (owner answer Q122), its context measured, its gate on the Google Cloud machine (§10 step 4, RTX19).

This spec changes nothing on DGX Spark, Linux AMD, Windows AMD or macOS beyond the registry's new entries, which those platforms never select. A test checks that each existing platform's selected entry and launch arguments are byte-identical before and after.

---

## 12. Rows

Sizes are agent-days **[E]**. Box classes: *none* (no hardware), *Linux build host*, *Windows build runner* (any Windows x64 machine, no GPU needed), *Google Cloud machine* (the L-RTX-G machine on the owner's cloud credit, stopped between rows), *Linux RTX 5090 box* (the Linux side of the Windows RTX gate box's dual boot, owner 2026-12-08), *Windows RTX gate box*, *Arm laptop gate box*, *DGX Spark night boxes* (the quality-night harness). Model class: *strongest* for engine and security rows, *mid* for installer and registry rows, *cheapest* for docs.

| Row | What | Depends on | Size | Box | Model |
|---|---|---|---|---|---|
| RTX1 | Toolchain probe: every engine kernel compiles with MSVC and the Windows CUDA toolkit for `sm_120a` (x64) and `sm_121a` (Arm64); a table of failures | – | 1 | Windows build runner | strongest |
| RTX2 | Linux x64 `sm_120a` build of the engine and its `linux/amd64` image; E1's kernel-instance table test | – | 2 | Linux build host | strongest |
| RTX3 | Discrete-memory path (E3, D1, D2) with the allocator stand-in tests | RTX2 | 3 | Linux build host, then the Google Cloud machine, then the Linux RTX 5090 box | strongest |
| RTX4 | Decode and prefill tuning for `sm_120` (E5); self-consistency Q-1 | RTX3 | 5 | the Google Cloud machine first, the 5090 numbers on the Linux RTX 5090 box | strongest |
| RTX5 | The 32 GB tier: the packing (owner answer Q73 of 2026-12-07), the drafter retrain for it, the measured context and sessions (M3) | RTX3 | 4 + 2 GPU-days | Linux RTX 5090 box (owner answer Q81); DGX Spark night boxes for its quality night | strongest |
| RTX6 | Registry entries and the refusal table (M1, H1, H2, R4), the byte-identity test of §11 | RTX5 | 1 | none | mid |
| RTX7 | Windows x64 engine build in CI and its zip; CUDA runtime inside the zip | RTX1, RTX2 | 2 | Windows build runner | strongest |
| RTX8 | Windows host seams for CUDA: DXGI local budget, NVML, the supervisor's restart-once rule (D2) | RTX7 | 2 | Windows RTX gate box | strongest |
| RTX9 | `install.ps1 -Role node` NVIDIA branch (§7.1, I1) | RTX6, RTX7 | 2 | Windows build runner, then Windows RTX gate box | mid |
| RTX10 | `install.sh` Linux RTX branch (§7.2, I3) | RTX2, RTX6 | 1.5 | Google Cloud machine, then the Linux RTX 5090 box | mid |
| RTX11 | Arm laptop build and its unified-memory path (E4) | RTX1, RTX7 | 4 | Arm laptop gate box | strongest |
| RTX12 | Speech-to-text on RTX nodes: the CPU build of NODE_SIDECARS, checked to allocate nothing on the card (owner answer Q64 of 2026-12-07) | RTX7 | 0.5 | Windows RTX gate box | mid |
| RTX13 | The gate script's RTX column (RG1 to RG20) for Windows and Linux | RTX9, RTX10 | 2 | none, then the gate boxes | mid |
| RTX14 | Quality nights: Windows RTX, Linux RTX, Arm laptop (Q-2) | RTX4, RTX5, RTX8, RTX11 | 2 box-days each | gate boxes served, DGX Spark night boxes as harness | – |
| RTX15 | Soaks, 8 h each (RG17) | RTX14 | 1 night each | gate boxes | – |
| RTX16 | Egress audit and security review: installer elevation, the service account, the driver check, the engine's listeners | RTX9, RTX10 | 1.5 | Windows RTX gate box | strongest |
| RTX18 | The L-RTX-G class: detection (H1) and registry entry for the cloud card, its memory budget measured (§5.1), the DGX Spark's default model entry (Q122) | RTX3 | 2 | Google Cloud machine | strongest |
| RTX19 | The gate RG1 to RG20 on L-RTX-G, its quality night (Q-2) and its soak (RG17) | RTX18, RTX13 | 2 + 1 night | Google Cloud machine | mid |
| RTX17 | Docs, the platforms page, the fit card entries (M2), release-notes lines | RTX13 | 1 | none | cheapest |

About 36.5 agent-days, summed from the rows, plus box time **[E]**. The critical path is the gate box's arrival (§10), then RTX8, RTX14 and RTX15.

### 12.1 Acceptance per row

| Row | Accepted when |
|---|---|
| RTX1 | The table lists every kernel with "compiles" or the exact error; a follow-up row exists for each error |
| RTX2 | The image builds in CI; the kernel-instance test passes; DGX Spark's image is byte-identical to before |
| RTX3 | The stand-in tests for D1 and D2 pass; on the Google Cloud machine and then the 5090 box `server start` logs every budget line with its source |
| RTX4 | Q-1 holds on the Google Cloud card and on the 5090; decode and prefill numbers recorded at 1 and 4 streams |
| RTX5 | The tier's packing passes its quality night on DGX Spark first, then Q-2 on the RTX card; the registry values come from the measurement |
| RTX6 | Tests for H1, H2, R4 and the §11 byte-identity pass |
| RTX7 | The zip builds in CI from a clean runner; `ragon-serve.exe --version` runs on a machine without the CUDA toolkit |
| RTX8 | D2's restart-once and stop-with-a-sentence both observed on the gate box |
| RTX9 | I1 tests pass; a fresh install on the gate box reaches RG1 |
| RTX10 | I3 tests pass; a fresh install on the Google Cloud machine and on the Linux RTX 5090 box serves |
| RTX11 | Q-1 on the laptop; WINDOWS_ARM §9.4's memory test passes |
| RTX12 | `/api/transcribe` answers from a client; NVML shows no allocation by the speech process |
| RTX13 | The gate script runs end to end on each box and writes the report |
| RTX14 | Q-2 passes on each class |
| RTX15 | RG17 passes on each class |
| RTX16 | RG15 exit 0; the review's findings are fixed or ruled out in writing |
| RTX18 | Tests for H1 with the cloud card's recorded adapter answer pass; `server start` on the Google Cloud machine logs every budget line with its source |
| RTX19 | RG1 to RG20, Q-2 and RG17 pass on the Google Cloud machine with a report; a VM restart stands for the reboot check, and a power cut is marked not applicable to a cloud machine in the report |
| RTX17 | The docs build; the fit card shows every class; no host name, address or person in the text |

---

## 13. Open points (each with its default)

| Question | Default |
|---|---|
| Q73 packing for 32 GB | ANSWERED: the existing 4-bit checkpoint (`qwen3.8-27b-minima-nvfp4-dflash2`), drafter retrained |
| Q74 quality bar on 32 GB | ANSWERED: the DGX Spark bar |
| Q75 speed bar | ANSWERED: measured and published in 0.9.11; the bar for 1.0 from the first measurement |
| Q76 Arm laptop memory sizes | ANSWERED: 128 GB and 64 GB (64 GB with the 32 GB packing) |
| Q77 the cloud RTX port | ANSWERED: a supported Linux RTX card class with its own gate |
| Q78 what the node offers | ANSWERED: everything a Windows AMD or Linux AMD node offers |
| Q79 installer | Coordinator default (owner may veto): one installer that detects the GPU |
| Q80 label if the box is late | Coordinator default (owner may veto): full support; 0.9.11 waits |
| Q81 engine work before the box | ANSWERED: the 5090 work waits for its box; the Google Cloud card's work starts now |
| P1 (Q122) the Google Cloud machine type and its model entry | ANSWERED: the RTX PRO 6000 (G4) machine, serving the DGX Spark's default model |
| Q85 Windows builds | Lead default (no answer in the 12-07 round, owner may veto): one CI job for x64 and Arm64 |
| Q64 speech-to-text | ANSWERED: on the CPU |
| Q90 soak | ANSWERED: 8 hours, zero failures |
| Q100 Linux distributions | ANSWERED: Ubuntu 24.04 and 26.04 |
