# Ragon 0.9.10 — release notes

Release notes for version 0.9.10. Speed figures are dated per platform (6 December 2026 for DGX Spark and AMD HIP; 10 December 2026, build `dfa377f5`, for Apple silicon Mac); every platform was signed off on its shipping build by 13 December 2026: DGX Spark `ragon-serve` `200e6577`, Windows `9D0C9E54`, Mac `c8202d4f`, all from engine line `7014eb5d`, tree `7dd7b6b7`. Sources of every figure: the 0.9.10 release pull request. The description between the first two `---` lines is checked by `scripts/release_notes.py --version 0.9.10` and `tests/test_release_notes.py`.

---

## Ragon 0.9.10

Ragon 0.9.10 brings local model serving to **four node platforms** — **NVIDIA DGX Spark** (and compatible 128 GB machines), **Apple silicon Mac** (M5 Max and M5 Pro), **Windows 11 systems with AMD Ryzen AI Max**, and **Linux on AMD Ryzen AI Max** — alongside paged KV and copy-on-write fork in `ragon-serve`, **Admin mode** in `ragon web` and the desktop app, the **VS Code extension**, **Scheduled Automations**, and offline **Desk work**.

### What you get

- **Four node platforms and pre-install fit checks.** An Apple silicon Mac (M5 Max or M5 Pro, 64 GB entry tier or 128 GB full tier) serves the model as a node on Metal (`ragon-serve`; jobs, pairing, model sync, Night Shift, search, voice and the forge come to the Mac node in a later release), using 4-bit quantized projections (`Q4`) and the Neural Engine by default (`RAGON_METAL_PROJ=fp8` and `RAGON_METAL_ANE=0` switch either off). Windows 11 x64 (`install.ps1 -Role node`, native HIP `ragon-serve.exe` under the `ragon-node` service) and Ubuntu 24.04 LTS x86-64 (`install.sh --role node`, `ragon-serve-hip` container) serve the model on AMD Ryzen AI Max+ 395 processors with Radeon 8060S graphics (`gfx1151`) and 64 GB or 128 GB of memory. Before downloading anything, `fit.sh` and `fit.ps1` inspect the machine offline and give a plain verdict. Hosts with **32 GiB** of memory are refused at server start with status `3` and one plain sentence naming the installed memory, the host reserve and what the 27B model needs.
- **Faster context sharing and bounded memory in `ragon-serve`.** `ragon-serve` uses a paged KV cache by default (supporting up to 262,144 tokens, 196,608 per session in the default setup), a global content-addressed prefix store scoped per LoRA adapter or explicit `X-Ragon-Share-Scope` header, and copy-on-write true fork so parallel branches share prompt pages without re-prefilling. `--auto-prefix` is off by default in 0.9.10 so independent sessions never share prefix pages unless asked. On Windows HIP, single-session starts (`--sessions 1`) omit unused side-prefill scratch (saving `1.2 GB` of idle memory in the Windows W2 check). Structured JSON schema output works on DGX Spark and on the Windows and Linux HIP servers; on Apple silicon Metal, structured output is off by default on the Mac in 0.9.10 (speed is unchanged when enabled). Image input works on DGX Spark; in 0.9.10, Mac, Windows on AMD and Linux on AMD nodes refuse image requests cleanly with an HTTP 400 error (`"images are not supported on the Metal backend"` / `"images are not supported on the HIP backend"`), with Mac image input arriving in the 0.9.11 release.
- **Admin mode (`Ask / Work / Admin`) in `ragon web` and the desktop app.** Accounts with the `admin` role get a third top-bar switch backed by live role checks on the primary node, typed policy gates, step-up password confirmation for destructive or remote risky actions, and durable queued jobs. Pages cover the Fleet Dashboard (health cards, history charts and node tags), Nodes and Placement, Accounts and the `--admin` audit log, Model Server controls, **Sidecars and the Air-gap switch**, **Keys and TLS certificate inventory** (read-only certificate fingerprints, SANs and UTC expiry, plus API key metadata and revocation; certificate renewal and revocation are not offered in the 0.9.10 release), **Host checks and scrubbed Support bundles**, per-node Forgejo cards, Night Shift, Energy and Power, Storage and Backups, Labs, and Developer diagnostics.
- **VS Code extension, Scheduled Automations, Desk work and controlled Browser.** `ragon ide install` installs the bundled `dreamference.ragon` extension into VS Code 1.96+ or compatible editors. `ragon automations` schedules recurring agent tasks with RFC 5545 `RRULE` rules under one inbox (`Night Shift` runs as the `night` kind, migrated with `ragon-admin night migrate`). `ragon desk` adds offline Word (`.docx`), Excel (`.xlsx`), PowerPoint (`.pptx`) and PDF creation and editing with visual page checks (`ragon desk check`) and snapshot undo (`ragon desk undo`), plus a plain-language Work view when you open a non-code folder. `ragon browser` adds a model-dispatched headless browser with per-origin approval and strict loopback/RFC1918 blocking. On Linux, the `amd64` desktop `.deb` now installs alongside `arm64`.
- **Fleet monitoring and messenger notices.** The node monitor adds fleet configuration (`ragon-admin monitor`), history queries (`ragon-admin monitor history`), power and unexpected-reboot detection, model-port reachability checks, Dashboard history charts, and automatic fleet health notices to admin messenger bridges.

### Measured quality

**SWE-bench Verified, 83 tasks** (the final night `rel10-final-night-1211`, 11–12 December 2026, `ragon-serve` `200e6577` on DGX Spark; the 83 tasks graded in all four arms of the night):

| Ragon 0.9.10 configuration | Solved | Rate |
| --- | --- | --- |
| Three attempts, automatic pick (chooser v1) | 68.5 of 83 | 82.5 % |
| Single attempt | 60 of 83 | 72.3 % |
| Ragon 0.9.9, single attempt, same 83 tasks | 56 of 83 | 67.5 % |
| Best of the three attempts (oracle) | 70 of 83 | 84.3 % |

The single-attempt comparison is paired on the same 83 tasks: 0.9.10 shows no regression against 0.9.9 (McNemar p = 0.503), and the difference is not claimed as an improvement. 83 of the 100 planned tasks were graded in all four arms: the 17 not graded are the alphabetical tails of three machines' sorted lists (9, 5 and 3 tasks; one of the five ran but was not graded), cut by the night's start-by time, not chosen by outcome. Reweighting each machine's slice to its full 20 tasks at that machine's own rates gives an estimate of about 80.9 % for three attempts and 68.9 % against 66.2 % for single attempts against 0.9.9; if all 17 had failed or all had passed, three attempts would score 68.5 % or 85.5 %. These numbers compare Ragon configurations on the project's own machines; they are not a leaderboard score.

**SimpleQA Verified, 1,000 questions:**

| Setting | F1 | Graded |
| --- | --- | --- |
| With web search (`ragon-search`, `ragon-fetch`) | 90.1 | 991 of 1,000 |
| Air-gapped (no web search; the setting nearest the benchmark's published no-tools setup) | 17.8 | 1,000 |

**Other systems' published scores** (published by their authors, different harness and hardware, not comparable run-for-run): none listed. The model card of the base model, `Qwen/Qwen3.8-27B` (Hugging Face, read 13 December 2026), publishes no SWE-bench Verified or SimpleQA Verified score, and no score is listed here without a source that was read.

### Platform availability and measured speeds

Speed and memory figures below are dated per platform (**10 December 2026** on build `dfa377f5` for Apple silicon Mac; **6 December 2026** for DGX Spark and AMD HIP, with the soak and memory figures of each platform's sign-off added):

| Platform | Memory tiers | Capabilities in 0.9.10 | Measured highlights |
| --- | --- | --- | --- |
| **NVIDIA DGX Spark and compatible machines** | 128 GB unified | Text, structured JSON output, image input, LoRA adapters | Signed 12 December 2026 on `ragon-serve` `200e6577` after the SWE-bench night above; true-fork `10K x 8` first token `0.630 s` (6 December; `0.606 s` on SGLang) |
| **Apple silicon Mac** (M5 Max, M5 Pro) | 64 GB entry · 128 GB full | Model serving (no jobs, pairing, model sync, Night Shift, sidecars or forge yet); Metal `ragon-serve`, Q4 projections and Neural Engine on by default; 64 GB entry-tier and 128 GB serving pressure gates passed (`dfa377f5`); 8-hour soak on an M5 Pro 64 GB passed (1,466 requests, 0 failed, no memory growth); a 128 GB M5 Max served four 262,144-token sessions and restarts itself in about 45 seconds; M5 Pro and M5 Max only (older Macs are refused); structured JSON output off by default in 0.9.10 (speed unchanged when enabled); HTTP 400 image refusal (image input in 0.9.11) | **M5 Max** (`dfa377f5`, 4 sessions, split on): `20.4 s` load, `1027 tok/s` 2K read (`2 s` first token), `1064 tok/s` 32K read (`30.4 s` first token; `0.122 s` second turn), `813 tok/s` 100K read (`123 s` first token; `0.12 s` second turn), `131 tok/s` short write, `116 tok/s` 4-stream write (`0.407 s` first token). **M5 Pro** (64 GB default, `dfa377f5`, 2 sessions, split off; `†` `f797cfb5`): `489.2 tok/s` 2K read (`4.209 s` first token), `451.7 tok/s` 32K read (`71.65 s` first token; `0.183 s`† second turn), `340 tok/s` 100K read (`294.1 s` first token; `0.231 s`† second turn), `71.15 tok/s` short write, `63.72 tok/s`† 4-stream write (`0.78 s`† first token) |
| **Windows 11 on AMD Ryzen AI Max+ 395** | 64 GB entry · 128 GB full | Native HIP `ragon-serve.exe` under `ragon-node`; text and structured output; HTTP 400 image refusal; 8-hour soak of the shipping build passed (1,572 requests, 0 failed); network audit passed | `6.00 s` model load; idle memory at 32K `24.68 GiB` against a `23.17 GiB` target (**above target, see Known issues**); idle at the largest context `38.88 GiB` against `38.51 GiB`; memory after a 32K and a 100K request within target |
| **Linux on AMD Ryzen AI Max+ 395** (Ubuntu 24.04 LTS) | 64 GB entry (36–40 GB carve-out) · 128 GB full (64 GB carve-out) | `ragon-serve-hip` container; text and structured output (16 of 16 structured requests in the soak); HTTP 400 image refusal; 8-hour soak passed (1,453 requests, 0 failed) | `1.95 s` warm load; `24.1 GiB` idle at 32K; `45.8 tok/s` single-stream coding decode |

### Before and after you update

1. **Updating:** update an existing installation with `ragon update` or re-run the release installer (`install.sh`, `install.ps1`).
2. **Linux on AMD Ryzen AI Max nodes:** before running `install.sh --role node`, set the firmware graphics memory carve-out (`UMA Frame Buffer Size` / `Variable Graphics Memory`) to **64 GB** on a 128 GB machine or **36 to 40 GB** on a 64 GB machine (never `Auto`), ensure kernel `6.18.4+`, Ubuntu HWE `6.17.0-19+` or OEM `6.14.0-1018+`, and add your user to the `video` and `render` groups.
3. **Night Shift schedules:** existing Night Shift tasks continue to work; run `ragon-admin night migrate` when ready to move legacy Night Shift entries into `ragon automations` as `night`-kind rules.
4. **Admin mode access:** the **Admin** switch in `ragon web` and the desktop app appears only for accounts with the `admin` role on the primary node (`ragon-admin node user list` shows roles).

### Known issues

- **Windows idle memory above target (W2):** on Windows 11 with AMD Ryzen AI Max+ 395, an idle `ragon-serve.exe` at 32K context holds 1.1 to 1.5 GiB more memory than the 0.9.10 target: `24.68 GiB` against `23.17 GiB` on the reference machine (`+1.51 GiB`), `26.4` against `25.3 GiB` and `26.51` against `25.40 GiB` on two other machines (`+1.1 GiB`); at the largest context the gap is `+0.37 GiB`. Memory after 32K and 100K requests is within target, and the 8-hour soak showed no growth (0.075 % per hour). 0.9.10 ships with this exception.
- **Image input on Mac, Windows on AMD and Linux on AMD:** in 0.9.10, Metal and HIP nodes serve text requests (and structured JSON on HIP; structured JSON output is off by default on Metal in 0.9.10) and refuse image attachments with an HTTP 400 error. Image input on Apple silicon arrives in the 0.9.11 release.
- **Apple silicon speed vs Splash:** on M5 Max and M5 Pro, model load, greedy prompt reading, single-stream short writing, four-stream total writing and idle memory are slower than Splash 1.7.4 today (while second-turn first-token latency and four-4K-stream first token are faster); every measured figure and loss percentage is published in the documentation speed table (`docs/nodes/mac.md` and `docs/speed-mac.json`).
- **Unsigned macOS and Windows desktop packages:** the macOS `.dmg` and Windows 11 installer remain unsigned in 0.9.10 (`xattr -cr /Applications/Ragon.app` on macOS; Smart App Control off on Windows 11 systems).
- **No egress audit on a Mac node:** in 0.9.10 the network audit exists for Linux nodes (strace) and Windows nodes only; the Mac node installer skips it and says so. A macOS audit is planned for 0.9.11. The Mac engine package is ad hoc signed, not notarised by Apple; the installer checks it against the release's signed checksums.
- **Mac and Windows nodes: use them on a trusted network only.** A Mac or Windows node serves the model on port 8000 to every computer on its local network, and in 0.9.10 nothing stands in front of it: unlike a DGX Spark node, it has no model gate, so it does not check a sign-in or an API key, does not use HTTPS and does not count requests per user. Neither node acts on a network marked public yet: the port stays open there too. Run a Mac or Windows node only on a home or office network you trust. On any other network, stop the node or turn the system firewall on with incoming connections blocked (on a Mac, also install with `--no-advertise` so other computers are not told the node is there).

---
