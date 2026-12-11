# Apple silicon Mac

<p><strong class="new-0910">New in 0.9.10</strong> 0.9.10 is coming on 20 December 2026; until it is tagged, the release installer installs 0.9.9.2, which sets up the macOS client to use a node over your network. Ragon 0.9.10 runs the model directly on an Apple silicon Mac (<strong>M5 Max</strong> and <strong>M5 Pro</strong>) with full node support.</p>

The speed table below is generated from dated measurements and shows how Ragon on Metal compares with Splash, the fastest competing Mac server measured on the same machines.

## Supported hardware and memory tiers

| Item | Requirement |
| --- | --- |
| Apple silicon chip | **Apple M5 Max** or **Apple M5 Pro** |
| Unified memory | **64 GB** (entry tier) or **128 GB** (full tier) |
| Operating system | macOS 26 or newer (`arm64`) |
| Macs below 36 GB | The installer and `ragon server` start with a clear warning (expect one short conversation at a time, and requests refused while other apps use memory); they are not refused |

Run the pre-install hardware check before downloading the model ([Will it run on your machine?](../get-started/will-it-run.md)):

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/fit.sh | sh
```

Once 0.9.10 is tagged, install the node on an M5 Max or M5 Pro with 64 GB or more of unified memory; run it once with `--dry-run` first to see every step without changing anything:

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash -s -- --role node --dry-run
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash -s -- --role node
```

The install checks the Mac first: an Apple M5 or later, the macOS version, the memory, FileVault and Remote Login. Below 36 GB it prints the same warning as `ragon server` (expect one short conversation at a time) and goes on; only a Mac that does not report its memory size is refused. Then it asks for your password once, for everything outside your home folder:

- the engine, checked against the release's signed checksums and unpacked root-owned under `/usr/local/lib/ragon`. The engine package is ad hoc signed in 0.9.10, not notarised by Apple;
- a hidden role account, `_ragon`, with no password and no shell, and its folder `/Library/Application Support/Ragon/node`;
- the model, about 22 GB, downloaded into that folder; a stopped download resumes when you run the install again (`--no-model` leaves it out);
- the node service: the LaunchDaemon `ai.dreamference.ragon-node`, run as `_ragon` and started at every boot, so the node comes back by itself after a restart. With FileVault on, it waits until someone unlocks the disk.

## What works in 0.9.10

- **Native Metal serving (`ragon-serve`)**: runs directly on the Mac's GPU through Metal with speculative decoding and the sparse drafter head — no container runtime or virtual machine.
- **Q4 projections by default**: 4-bit quantized projections are the Mac default (`103.1 tok/s` vs `77.7 tok/s` with FP8 projections on M5 Max short writing, with paired quality parity at `28/39` vs `26/39`). Set `RAGON_METAL_PROJ=fp8` in the server environment to run FP8 projections instead.
- **Neural Engine on by default**: Apple's Neural Engine assists long-prompt prefill alongside the GPU (paired quality check `28/39`), with Neural Engine slices compiled at model load (`65.00 s` first token on a 32K prompt on M5 Pro vs `79.28 s` before load-time slice compilation). Set `RAGON_METAL_ANE=0` to run on the GPU alone.
- **Same node services**: the terminal agent (`ragon`), the web UI (`ragon web`), the desktop app, local accounts, `ragon server start|stop|status` and node discovery work like on any Ragon node (there is no egress audit on a Mac in 0.9.10, see below). Other computers connect the same way: [Using a DGX Spark from another computer](connect.md).
- **Image input**: arrives in **0.9.11**. In 0.9.10 a Mac node answers any request containing an image with a clear HTTP 400 refusal (`"images are not supported on the Metal backend"`); text requests are unaffected.
- **Structured JSON output and the 64 GB serving pressure gate**: in final testing on Metal.

## What a Mac node does not do in 0.9.10

- **No image input.** A request with an image attachment is refused (`HTTP 400`); send text and code only, or use a DGX Spark node for images. Image input on a Mac node arrives in **0.9.11**.
- **No egress audit.** `ragon audit egress` cannot check a Mac node: the audit exists for Linux (strace) and Windows only, and the installer skips it and says so. A Mac node therefore has no machine-checked proof that it opens no outside connection. A macOS audit is planned for **0.9.11**.

Both are recorded as "not in 0.9.10 scope" by the Mac node's acceptance gate, not as passed checks.

## Where it is slower today

- Reading long prompts, writing with four streams at once, and short single-stream answers are slower than Splash today; the table below shows each row and names where Ragon is slower.
- Greedy rows run at temperature `0`. Coding agent turns sample at the server's default temperature, where tree-drafting speed-ups differ; the sampled row (`S8s`) is in final testing on both chips.

## Measured: Ragon against Splash

Same Mac, same prompts, 400 generated tokens, median of 3 repetitions, Splash in its default mode (version and model listed under each chip). Units: tokens per second (`tok/s`, higher is better) or seconds (`s`, lower is better). Every row is **greedy (temperature 0)** unless marked `sampled`.

<!-- mac-speed:begin -->

<style>.mac-speed-wrap table:not([class]) :is(th,td){overflow-wrap:normal;word-break:normal}.mac-speed-wrap table:not([class]) :is(th,td):nth-child(n+2){white-space:nowrap}</style>

> Measured 6 December 2026; final figures come with the release. Cells marked **in final testing** are running on the release gate.

#### M5 Pro (Apple M5 Pro, 64 GB unified memory)

Splash 1.7.4, default mode, model `unsloth/Qwen3.8-27B-GGUF UD-Q4_K_M`. Ragon 0.9.10 (Metal, Q4 projections and Neural Engine on by default), greedy (temperature 0) unless marked `sampled`, median of 3 repetitions; measured 6 December 2026; final figures come with the release.

<div class="mac-speed-wrap" style="overflow-x:auto" markdown="1">

| Row | Ragon | Splash (default) | Result |
| --- | --- | --- | --- |
| S3 Read a 2K-token prompt (tok/s) | 460.6 | 685.9 | slower by 33 % |
| S4 First token after a 2K prompt (s) | 4.477 | 3 | slower by 33 % |
| S6 Read a 100K-token prompt (tok/s) | in final testing | in final testing | in final testing |
| S8 Write a short answer (tok/s) | 63.9 | 88.9 | slower by 28 % |
| S8s Write a short answer, sampled (server default temperature) (tok/s, sampled) | in final testing | in final testing | in final testing |
| S13 Four short streams, total write (tok/s) | in final testing | 205.9 | in final testing |
| S13t Four short streams, first token (s) | 0.691 | 0.662 | level (-4 %) |

</div>

Where Ragon is slower than Splash today: S3, S4, S8.

#### M5 Max (Apple M5 Max, 128 GB unified memory)

Splash 1.7.4, default mode, model `unsloth/Qwen3.8-27B-GGUF UD-Q4_K_M`. Ragon 0.9.10 (Metal, Q4 projections and Neural Engine on by default), greedy (temperature 0) unless marked `sampled`, median of 3 repetitions; measured 6 December 2026; final figures come with the release.

<div class="mac-speed-wrap" style="overflow-x:auto" markdown="1">

| Row | Ragon | Splash (default) | Result |
| --- | --- | --- | --- |
| S3 Read a 2K-token prompt (tok/s) | 803.2 | 1280 | slower by 37 % |
| S4 First token after a 2K prompt (s) | 2.568 | 1.6 | slower by 38 % |
| S6 Read a 100K-token prompt (tok/s) | 676.8 | 885 | slower by 24 % |
| S8 Write a short answer (tok/s) | 103.1 | 153.5 | slower by 33 % |
| S8s Write a short answer, sampled (server default temperature) (tok/s, sampled) | in final testing | in final testing | in final testing |
| S13 Four short streams, total write (tok/s) | 60.5 | 365 | slower by 83 % |
| S13t Four short streams, first token (s) | in final testing | 0.46 | in final testing |

</div>

Where Ragon is slower than Splash today: S3, S4, S6, S8, S13.

<!-- mac-speed:end -->

The machine-readable rows are in [`speed-mac.json`](../speed-mac.json). To run the benchmark harness on your own Mac, see [Run the benchmarks yourself](../run-benchmarks.md).

## Troubleshooting {#troubleshooting}

### `ragon-serve` refuses to start on a 32 GiB Mac

The 27B model and its KV cache do not fit alongside macOS in 32 GiB. `ragon-serve` exits with status `3` and one plain sentence naming the installed memory, the host reserve and the memory the model needs. Use the Mac as a client connected to a 64 GB+ node ([Installation](../get-started/installation.md#install-macos)).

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
