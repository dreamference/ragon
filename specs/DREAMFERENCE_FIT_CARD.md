# The fit check and the speed card

**Proposed, 2026-11-30; nothing built.** Written from the owner's decision of 2026-11-30 ("yes write a spec and do it for 0.9.11"). Target release: **0.9.11**, the first release after 0.9.10.
**Builds on:** [RAGON_NODE](./DREAMFERENCE_RAGON_NODE.md), [MAC_NODE](./DREAMFERENCE_MAC_NODE.md), [WINDOWS_NODE](./DREAMFERENCE_WINDOWS_NODE.md), [RAGON_AMD_NODES](./DREAMFERENCE_RAGON_AMD_NODES.md), [RAGON_EGRESS](./DREAMFERENCE_RAGON_EGRESS.md), [PLATFORM_QUALITY](./DREAMFERENCE_PLATFORM_QUALITY.md), [PROFILING](./DREAMFERENCE_PROFILING.md), [docs/dev/host-safety.md](../docs/dev/host-safety.md), [docs/dev/install-modes.md](../docs/dev/install-modes.md).

Every figure below carries a tag: **[M]** measured (on the project's machines, with the measurement named), **[E]** an estimate derived from a measured row by a stated rule, **[?]** unknown.

---

## 0. Summary for the review

Two small features answer the question every visitor asks first, `will it run on my machine, and how fast?`:

- **Part A, the fit check (before install).** One command that needs nothing installed reads the chip, the memory, the GPU, the OS version and the free disk, and answers in a few seconds: the tier (**full**, **entry**, **warning** on a 32 GB or 48 GB Mac, or **client only**) with the reason in one plain sentence, the expected reading and writing speed and the number of conversations from a table shipped with the release (each number marked measured or estimated), and what to do next. The same check is the installer's first step and, as a static table, a section of the website. It never downloads the model and never loads anything heavy.
- **Part B, the speed card (after install).** `ragon card` (and `ragon-admin card` on a GB10, which calls it), and a button in the app's Admin mode, run a 60-second test on the real model server through the normal gate and produce a small card with that machine's own numbers: a text card and an image card, saved locally, with a copy button. Nothing is uploaded; the user posts it if they want to.

Both obey the standing product rules: **no telemetry** (everything is computed on the machine, nothing is sent anywhere); **no other product named** in public or product text except Codex (a comparison says "a general local runner"); **20 languages** for every user-facing string on the site and in Admin mode; **tests never touch the real machine**.

Decisions with defaults are in §2; the row plan is §10; the first shippable slice is the fit check (§10.2).

## 1. Goals and non-goals

### 1.1 Goals

1. A visitor learns, before downloading anything, which tier the machine is and what speed to expect, in under 10 seconds of wall time on every supported OS.
2. The installer never installs a node on a machine that cannot hold the model (host safety applies before install, not only before load).
3. An owner gets a card with numbers that are true for their machine and safe to post: no host name, user name, serial or network detail ever.
4. Every expectation the product shows can be traced to a measured row in the repository.

### 1.2 Non-goals

- No leaderboard, no upload, no "share" button that talks to a network service; "copy" puts the card on the clipboard and "save" writes a file, nothing more.
- No benchmark suite: the card is a 60-second health-and-speed snapshot, not the profiling of [PROFILING](./DREAMFERENCE_PROFILING.md) or the bars of the release gate.
- No quality score on the card (the card measures speed; quality is [PLATFORM_QUALITY](./DREAMFERENCE_PLATFORM_QUALITY.md)'s).
- The fit check does not install anything, change any setting, or ask for an administrator's password.

## 2. Decisions for the owner

Each has a recommended default (first). The questions file of the job that wrote this spec carries the same set.

| # | Question | Default | Alternatives |
|---|---|---|---|
| **FC1** | 48 GB Macs (under study): what does the fit check say? | on Macs, the warning tier of §3.1 since 2026-12-08 (lead default, owner may veto, question Q135); before that: **client only**, with the sentence "48 GB is under study; today the model does not fit with room for a conversation" and no speed | entry with "estimated, 1 conversation, about 64K context" once the memory fixes (R0) land |
| **FC2** | Apple chips with enough memory but no measured row (M3, M4 families; M1/M2 until the Apple8 fix lands) | **client only today**, sentence "not yet checked on this chip generation"; the release table moves a family to full/entry when a measured row exists | full/entry by memory with speed "not measured yet" (risk: the M2 gave wrong text before its fix) |
| **FC3** | The image card's format | **PNG 1200×630** (the common link-preview size), rendered in Rust (`resvg`, no network, no system fonts: the font is embedded), plus the SVG it was drawn from | SVG only (most sites do not accept it); PNG only from the app (no image from the command) |
| **FC4** | Comparison line ("x times a general local runner") on the card and in the fit check | **fit check and website only, never on the card** (the card is the machine's own numbers only) | also on the card, with the date and "measured by us on the same chip family" |
| **FC5** | Where the fit check is served | **a release asset beside the installers** (`fit.sh`, `fit.ps1`, signed in `SHA256SUMS`), linked from the site | also a copy on the website's own domain (one more place to keep in step) |
| **FC6** | The 4-stream row of the card | **optional, off by default** (`ragon card --streams 4`, a checkbox in the app): it doubles the test time on the slower chips | on by default with a 90-second budget |

## 3. Tiers

### 3.1 The rule

A machine's tier is decided by three facts, in this order. The first that fails decides.

1. **A supported engine for the chip family.** The node engine runs on: the NVIDIA GB10 (Linux, CUDA); the AMD `Ryzen AI Max+ 395` / `gfx1151` (Windows 11 and Linux); Apple silicon with a measured row (today the M5 family) on **the newest macOS** the Metal engine needs (Metal 4 / MSL 4.0; macOS 27.2 or later; the check names the version from the release table, not from code). Anything else is a **client** of a node.
2. **Memory.** Nominal unified memory, rounded as in §3.3:
   - **128 GB: full.** The model, the drafter and the paged KV pool with room for many conversations [M].
   - **64 GB: entry.** The same per-conversation speed as the 128 GB machine of the same chip, fewer conversations (§4). On a 64 GB Mac the default is two conversations of 131,072 tokens each, dropping to one by itself when apps hold memory (owner ruling of 2026-12-08, in force after that night's run).
   - **48 GB: under study** (FC1; today client only, except on a Mac, where a 48 GB Mac gets the warning tier of 32 GB Macs below until FC1 gives it a row of its own: lead default, owner may veto, question Q135). The estimate: about 2 conversations at 65K after the memory fixes; not viable before them [E] (internal estimate of 2026-11-30, the Metal paged-KV estimate).
   - **32 GB on a Mac: a node with a clear warning** (owner ruling of 2026-12-08 on the Mac memory guard of 0.9.10: the start reserve equals the request reserve, and the request guard stays active). The model's fixed part alone (25-28 GiB on Metal today) leaves almost no room [M], so the card says so and the guard may stop a request to protect the Mac.
   - **32 GB on other machines, and below 32 GB everywhere: client only.**
   - Linux on AMD `gfx1151` remains client-only below 96 GB in 0.9.12 (#4747). For 0.9.13, §3.4 defines the proposed 64 GB entry tier and the physical proof required before it ships (#5248).
   - Sizes between the steps (96 GB) take the step below (64 GB: entry).
3. **Free disk.** The release table's `disk_needed_gb` (model, drafter, engine and headroom). Less than that is not a different tier: the answer stays the tier and the "what to do next" line says how much to free.

The fit check, the installer and the card all use the same rule, written once in the release table's `rules` block (§5) so that the shell, PowerShell and Rust readers do not each carry their own thresholds.

### 3.2 The sentence

Each answer is one plain sentence, from a fixed list (translated with the site's strings), filled with the facts read. Examples (English):

- full: "This Mac (Apple M5 Max, 128 GB, macOS 27.2) runs Ragon as a full node."
- entry: "This machine (AMD Ryzen AI Max+ 395, 64 GB, Windows 11) runs Ragon as an entry node: the same speed per conversation as the 128 GB model, with fewer conversations at once."
- warning, memory (a 32 GB Mac): "This Mac (Apple M5 Pro, 32 GB, macOS 27.2) can run Ragon as a node, but the model leaves almost no room: expect one short conversation, close large apps, and Ragon may stop a request to keep the Mac responsive. Using it as a client of a larger node is faster."
- client, memory: "24 GB is not enough to hold the model with room to work; this machine can use Ragon as a client of a node."
- client, OS: "The Mac engine needs macOS 27.2 or later; this Mac has macOS 15.1. After an update it runs Ragon as an entry node."
- client, chip: "Ragon's model server does not run on this chip yet; this machine can use Ragon as a client of a node."
- client, chip generation: "Ragon has not yet been checked on this chip generation (Apple M4); for now it can use Ragon as a client of a node." (FC2)

No sentence names another product, and no sentence promises a date.

### 3.3 Reading memory honestly

What the OS reports is not the nominal size, and on some chips it is not even the whole memory:

| Platform | Read | Why |
|---|---|---|
| macOS | `sysctl -n hw.memsize` | exact |
| Linux, GB10 | `MemTotal` from `/proc/meminfo` | reports about 119 GiB of 128 GB; the rounding absorbs it |
| Linux, AMD `gfx1151` | `MemTotal` + `mem_info_vram_total` of the `amdgpu` device under `/sys/class/drm` | the BIOS carve-out for the GPU is missing from `MemTotal` |
| Windows | the sum of `Win32_PhysicalMemory.Capacity` (CIM) | `TotalPhysicalMemory` leaves out the GPU carve-out (a 128 GB box with a 96 GB carve-out reports 32 GB) |

Rounding: the nominal size is the smallest of 16, 24, 32, 36, 48, 64, 96, 128, 192, 256 GB that is at least the bytes read; a reading below 85 % of that size takes the step below. The answer shows the nominal size ("128 GB"), never the bytes.

### 3.4 Memory tiers and the 64 GB AMD Linux default profile (#5248)

**Today.** The Linux planner requires a 60 GB firmware carve-out and at least 16 GB left for Linux (`dreamference/hardware/gpu_platform.py:53–55,275–305`). The paged profile budgets weights, a prefix store and session pages (`gpu_platform.py:385–425`). Host preflight also checks usable RAM before model start (`dreamference/vllm_server/vllm_server_manager.py:153–173,2808–2812`). The 64 GB Linux row in `release/fit-table.json:214–219` cites a 128 GB run.

**Default proposed for 0.9.13.** Keep the existing larger-machine profile. On nominal 64 GB `gfx1151`, select one entry session at 32,768 tokens using the standard 27B 4-bit model family and a compact prefix store. Start with a supported firmware UMA range of 40–48 GiB and at least 16 GB Linux `MemTotal` (decimal, measured separately). Admit a split only if the measured device budget covers weights, workspace, reserve and the full session, and host preflight covers sidecars and the load. Share these decisions across the planner, preflight, installer, fit check and platform table. Keep the existing PSI watchdog and use dedicated VRAM for this budget.

**Open owner question.** If the standard model cannot fit a split that a physical 64 GB machine offers, should the entry tier use a smaller model? Default to the standard family and keep the affected split client-only until it passes the proof. Leave the drafter out of the entry recipe if necessary and record that choice with the result.

**What a user sees.** A supported split reports **entry**. On a machine eligible to run a node, interactive script setup asks once whether to install as a node or a client. An unattended run without `--role` stops before installation and tells the caller to pass `--role node` or `--role client`. When the node starts, it prints the chosen profile, measured split, context and session count. Unsupported splits report **client** and explain which firmware carve-out or host RAM requirement failed. An explicit node install or server start with insufficient memory refuses before the engine starts. Keep 64 GB listed as client-only for release purposes until a physical kit passes.

**Numbered tests to write first.**

1. `tests/test_gpu_platform.py::test_strix_64gb_entry_split_and_single_session_budget` exercises 40, 44 and 48 GiB carve-outs with enough host RAM and a fitting model, then rejects insufficient GPU or host memory. Verify the larger profile still uses its existing budget.
2. `tests/test_vllm_server.py::test_strix_64gb_default_selects_entry_profile_and_enforces_host_preflight` starts with default settings. A fitting split plans one 32,768-token session. Low `MemAvailable` refuses before engine launch, and the admitted launch still arms the watchdog.
3. `tests/test_release_install.py::test_fit_and_install_agree_on_strix_64gb_split` feeds the same admitted and refused splits to fit and installer. Verify that an eligible interactive install prompts once, an ineligible interactive install selects the client, an unattended run without `--role` stops with an instruction to pass it, and an explicit node install on an unsupported split stops with the fit reason.
4. `tests/test_fit_table.py::test_64gb_amd_linux_entry_requires_physical_64gb_measurement` rejects a 64 GB measured entry citing a 128 GB note.
5. `runs/5248.sh` verifies installed capacity from hardware inventory, starts with default selection, completes a real prompt and tool-call round trip, restarts and passes the short node rows. Record the selected profile, firmware VRAM, Linux `MemTotal` and `MemAvailable`, and the tested context and session count. A kernel-capped 128 GB host is insufficient evidence.

## 4. The release table

The table lives in the repository as `release/fit-table.json` (schema in §5) and ships inside both fit scripts and the launcher at release time. Seed rows for 0.9.11, from the measurements of 2026-11 (one stream unless said; reading = cold prefill at 32K tokens; writing = decode with the drafter, the product's normal setting; first token at 2K):

| Chip family | Memory | OS | Tier | Reading tok/s | Writing tok/s | First token 2K | Conversations at once | Source |
|---|---|---|---|---|---|---|---|---|
| NVIDIA GB10 | 128 GB | Linux | full | about 2,190 [M] | 65-70 [M] | [?] | 10 (paged KV, 32 GiB pool, the 10-conversation mix) [M] | GB10 speed lanes 2026-11-21; paged fair test 2026-11-30 |
| Apple M5 Max | 128 GB | macOS 27.2 or newer | full | 934 [M] | 80.6 [M] | 2.4 s [M] | 14 at 65K [E] (computed from the server's plan) | Mac comparison table 2026-11-30 |
| Apple M5 Pro | 64 GB | macOS 27.2 or newer | entry | 434 [M] | 45.6 [M] | [?] | 2 at 131,072 by default, 1 when apps hold memory (owner ruling of 2026-12-08) | Metal speed on the 64 GB mini 2026-11 |
| AMD Ryzen AI Max+ 395 | 128 GB | Windows 11 | full | 508 [M] | 38 without drafter [M]; with drafter [?] | 3.8 s [M] | [?] (4 streams measured: 34 tok/s total) | Windows comparison table 2026-11-30 |
| AMD Ryzen AI Max+ 395 | 128 GB | Linux | full | 333-337 [M] (agent-long run) | within 1 % of Windows [M] | [?] | [?] | 1.0 speed bars plan 2026-11-23 |
| AMD Ryzen AI Max+ 395 | 64 GB | Windows 11 / Linux | entry | as the 128 GB row [E] (same chip) | as the 128 GB row [E] | as the 128 GB row [E] | 2 [E] | the entry-node plan |
| Apple M2 Ultra | 128 GB | macOS 27.2 or newer | client only until the Apple8 fix lands (FC2) | — | — | — | — | the M2 Ultra setup 2026-11-30 (wrong text before the fix) |

Rules for the table (the honesty rules, §8, made concrete):

- A **[M]** cell names a measurement file committed under `release/fit-measurements/<date>-<chip>.md`: the measured table, the engine commit, the method and the date, copied from the internal report with every host name, user name and address removed. A test fails a [M] cell whose file is missing.
- An **[E]** cell names the [M] row it derives from and the rule (`same_chip_less_memory`, `server_plan`); an [E] without a measured base is refused by the test.
- A [?] cell is shown as "not measured yet". Nothing is filled by guess.
- The GB10 first token and the Windows drafter rows are the first gaps to measure before the 0.9.11 cut (row R13).
- The table is regenerated per release from the measurement files (`scripts/fit_table.py build`), never edited by hand in the release branch.

### 4.1 Comparison lines

Allowed only where a measured comparison table for that chip family exists, always with its date and the words "a general local runner" (never a name). Seeds:

- Apple M5 Max: "Reads long prompts at about the speed of the fastest general local runner and writes about as fast as the best of them, measured 2026-11-30."
- AMD Ryzen AI Max+ 395, Windows: "Reads and writes about 1.6 times as fast as a general local runner in its best setting, measured 2026-11-30."
- GB10: none until the GB10 comparison table is finished.

Where a comparison shows a loss on a row the product cares about (the second turn on Windows), the line does not cherry-pick: it either covers reading and writing only, as above, and says so, or it is not shown. Where they appear is FC4.

## 5. Formats

### 5.1 `release/fit-table.json`

```json
{
  "schema": 1,
  "release": "0.9.11",
  "rules": {
    "nominal_sizes_gb": [16, 24, 32, 36, 48, 64, 96, 128, 192, 256],
    "below_fraction": 0.85,
    "tiers": [{"min_gb": 128, "tier": "full"}, {"min_gb": 64, "tier": "entry"}, {"min_gb": 32, "tier": "warning", "os": "macos"}, {"min_gb": 0, "tier": "client"}],
    "disk_needed_gb": 0
  },
  "families": [
    {"id": "nvidia-gb10", "match": {"os": "linux", "gpu_pci": "10de:2e12", "gpu_name": "GB10"}, "engine": true},
    {"id": "apple-m5", "match": {"os": "macos", "cpu_brand_re": "^Apple M5"}, "engine": true, "min_os": "27.2"},
    {"id": "apple-m2", "match": {"os": "macos", "cpu_brand_re": "^Apple M2"}, "engine": false, "reason": "chip_generation"},
    {"id": "amd-gfx1151", "match": {"cpu_brand_re": "Ryzen AI Max\\+? 395"}, "engine": true}
  ],
  "rows": [
    {"family": "apple-m5", "memory_gb": 128, "os": "macos", "tier": "full",
     "read_tps": {"value": 934, "kind": "M", "source": "release/fit-measurements/2026-11-30-apple-m5-max.md"},
     "write_tps": {"value": 80.6, "kind": "M", "source": "..."},
     "first_token_2k_s": {"value": 2.42, "kind": "M", "source": "..."},
     "conversations": {"value": 14, "kind": "E", "from": "server_plan", "base": "..."},
     "compare": {"key": "fc.compare.m5max", "date": "2026-11-30", "source": "..."}}
  ]
}
```

`disk_needed_gb` is filled at release time from the model registry's download sizes (`RELEASE_HOSTED_MODELS`) plus a fixed headroom, by `scripts/fit_table.py build`; the spec does not fix the number. `kind` is `M`, `E` or absent (unknown). The sentence keys (`fc.*`) are translated in the site's and the app's string files.

### 5.2 The fit check's output

Human text by default (in the language of the terminal's locale when it is one of the 20, else English); `--json` prints one object for scripts and the installer:

```json
{"schema": 1, "release": "0.9.11", "tier": "full", "reason_key": "fc.reason.full",
 "facts": {"os": "macos", "os_version": "26.2", "chip": "Apple M5 Max", "gpu_cores": 40,
           "memory_gb": 128, "disk_free_gb": 412},
 "expect": {"read_tps": {"value": 934, "kind": "M"}, "write_tps": {"value": 80.6, "kind": "M"},
            "first_token_2k_s": {"value": 2.42, "kind": "M"}, "conversations": {"value": 14, "kind": "E"}},
 "next_key": "fc.next.install_node", "disk_short_gb": 0}
```

`facts` never contains a host name, a user name, a serial number, a MAC or IP address, a path or a volume name.

## 6. Part A: the fit check

### 6.1 Commands

```
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/fit.sh | sh          # macOS, Linux
irm https://github.com/dreamference/ragon/releases/latest/download/fit.ps1 | iex             # Windows
```

Both are short scripts (a few hundred lines), POSIX `sh` and Windows PowerShell 5.1 respectively, with the release table embedded as a literal at release time. They need nothing installed: no Python, no `jq`, no administrator rights. The download of the script is the only network use; the script itself makes **no** network request (a test checks there is no `curl`, `wget`, `nc`, `Invoke-WebRequest`, `Invoke-RestMethod`, `Net.WebClient` or `/dev/tcp` in it, and runs it in a network namespace with no interfaces).

### 6.2 What it reads

Only cheap, read-only queries, each with a 5-second timeout; a query that fails or times out leaves its fact unknown, and an unknown fact never raises the tier.

| Fact | macOS | Linux | Windows |
|---|---|---|---|
| OS and version | `sw_vers -productVersion` | `/etc/os-release` `NAME`, `VERSION_ID` | CIM `Win32_OperatingSystem` `Caption`, `Version` |
| Chip | `sysctl -n machdep.cpu.brand_string` | `/proc/cpuinfo` `model name` (x86), `lscpu` (arm64) | CIM `Win32_Processor.Name` |
| GPU | GPU cores from `ioreg -rc AGXAccelerator` (`gpu-core-count`) | `nvidia-smi --query-gpu=name` if present, else PCI ids under `/sys/bus/pci/devices` (as `install.sh`'s `is_gb10`); `amdgpu` devices under `/sys/class/drm` | CIM `Win32_VideoController.Name` |
| Memory | §3.3 | §3.3 | §3.3 |
| Free disk | `df -k` of the home folder's volume | `df -k` of the home folder's volume | `Get-PSDrive` of the profile's drive |

Never read: the host name, the user name, serial numbers (`ioreg` is asked for the GPU accelerator class only; `system_profiler` is not used, it is slow and prints the serial), network interfaces.

Each probe goes through one function per fact, and the scripts read a fixture directory instead when `RAGON_FIT_FIXTURES` is set (the pattern of `RAGON_PCI_DEVICES` in `install.sh`). This is the only test seam.

### 6.3 What it prints

```
Ragon fit check (release 0.9.11)
  Apple M5 Max, 40-core GPU · 128 GB · macOS 27.2, 412 GB free

  Tier: full node
  This Mac runs Ragon as a full node.

  What to expect (measured on the same chip and memory, 2026-11-30):
    reading   about 934 tokens/s   (a 32,000-token prompt in about 35 s)   measured
    writing   about 81 tokens/s                                             measured
    first word after a short question: about 2.4 s                          measured
    conversations at once: about 14                                         estimated

  Next: install the node:  curl -fsSL …/install.sh | sh -s -- --role node
```

A "client only" answer names the next step as installing the client and, where a node is on the network, using it; it never suggests forcing a node install. One exception (decision of 2026-12-24): on an M5 or later Mac with 32 GB to less than 48 GB the answer stays "client only" and adds that the Mac can be installed as a node by hand with `install.sh --role node`, for one short conversation at a time; the installer then installs the node and says that the fit check counts this Mac as a client; it says so only when nothing refuses the Mac. Below 32 GB the model does not fit, so neither offers this (#2357); the installer still admits such a Mac with its small-memory warning.

### 6.4 In the installer

`install.sh` and `install.ps1` run the same check as their first step (the fit script is shipped beside them and the installer sources the same functions; one copy of the logic per shell):

- The answer is printed as the first step line (`step done "fit: full node (Apple M5 Max, 128 GB)"`).
- `--role node` on a machine the check calls client only stops with the reason sentence before anything is installed (host safety before install). On a warning-tier Mac it shows the warning sentence and installs the node after the user's yes; unattended (`--yes`) it installs and prints the warning. `--force-role node` is **not** added: a machine that cannot hold the model must not get a node.
- From 0.9.13, an interactive script run without `--role` asks once on a node-capable machine whether to install the node or client, and selects the client on a client-only machine. Unattended runs must pass `--role`.
- Disk short: a warning step with the amount to free; a node install stops before the model download, not after.

### 6.5 On the website

A static section `Will it run on my machine?` (all 20 languages) generated by `website/src/website_builder.py` from `release/fit-table.json`: one row per chip family and memory size with tier, reading, writing, conversations, each marked measured or estimated, the source date, and the two commands of §6.1. No script on the page reads the visitor's machine (a browser cannot read memory size honestly, and the site sends nothing).

## 7. Part B: the speed card

### 7.1 Commands and button

- `ragon card [--streams 4] [--json] [--out DIR]`, a launcher subcommand (Rust, a new leaf crate `ragon-rs/card/`), so it exists on every node: GB10, Mac and Windows (the Mac and Windows node halves are launcher subcommands, WN1 b / MN1).
- `ragon-admin card` on a GB10 runs `ragon card` with the same arguments (one implementation).
- **Admin mode → Node → "Speed card"** in the app: runs the same command, shows the image card, offers **Copy text**, **Copy image**, **Save**, and the 4-stream checkbox (FC6). Strings in all 20 languages.

### 7.2 The gate

The card measures the model server as it runs; it never starts, stops or reconfigures it. It refuses, with one sentence each, when:

1. **The model server is not running or not healthy** (the normal health check of the endpoint in `DREAMFERENCE_VLLM_HOST` or the node's own): "Start the model server first" with the command of the platform (`ragon-admin server start` on a GB10, `ragon server start` on a Mac or Windows node). Starting it is the existing command and goes through the existing host-safety gates (`check_host_safety()`, the engine's plan, the PSI watchdog); the card never loads anything itself.
2. **A benchmark or a night run holds the node**: Night Shift's runner lock (`NightShiftQueue.runner_lock`, also held by SWE-bench) or the GPU lock of a measurement lane. "A night run is using this node; try again after it ends."
3. **The server is busy**: any request in flight (the engine's metrics: running sessions > 0, or requests waiting). "N conversations are running; the card measures an idle server." A running conversation would make both the card and the user's work slower and wrong.
4. **Host memory is low**: MemAvailable (or the macOS/Windows equivalent) under the engine's host reserve plus the test's own need (the client and its prompts: a few MB). The card adds no model memory, so this almost never trips; it exists so the card is inside host safety's rules, not beside them.
5. **The served model is not the release's default model** (asked of the server, `model_key_for_served_id`, never the config): "The card measures the default model; this server runs another." A card must compare across machines.

`--json` refusals carry a stable `refused` key per reason, for the app.

### 7.3 The test (about 60 seconds)

All requests go to the local endpoint (loopback, or the node's own address on a node that serves elsewhere on the same machine), through the same OpenAI-compatible API the agent uses, streaming. Each request carries a unique nonce prefix so no cache hit flatters the numbers; temperature 0; end-of-sequence banned for the timed writing so the length is fixed.

| Step | What | Budget | Number |
|---|---|---|---|
| 0 | warm-up: one 16-token request | 5 s | none (load and compile out of the timings) |
| 1 | first token: a fixed 2,000-token prompt, 1 token out | 10 s | first token, seconds |
| 2 | reading: a fixed 8,000-token prompt, 1 token out | 25 s | prompt tokens ÷ time to first token, tokens/s |
| 3 | writing: a short prompt, 256 tokens out, with the drafter as served | 15 s | (n−1) ÷ (t_last − t_first), tokens/s |
| 4 (optional) | 4 streams: 4 distinct 2,000-token prompts at once, 128 tokens each | 30 s | total tokens/s across the 4 |
| — | conversations | 0 s | the server's own plan (`sessions` at its `max_context`, the line ragon-serve prints) |

The prompts are fixed text shipped with the release (`ragon-rs/card/prompts/`), the same on every platform, so two cards of the same release compare. A step that exceeds its budget is cut and its number shown as "did not finish in time" rather than extrapolated. The whole test has a hard wall of 90 seconds (120 with 4 streams). The 8,000-token reading prompt fits the slowest supported machine in budget (434 tok/s → about 19 s).

Reading at 8K is lower than the table's 32K figure on some chips and higher on others; the card says "reading (8,000-token prompt)", and the table says "32,000-token prompt", so neither is passed off as the other.

### 7.4 What the card shows

Exactly these fields, nothing else:

| Field | Example | From |
|---|---|---|
| Product name | Ragon | fixed |
| Tagline | Match Anthropic and OpenAI on hardware you own. Fully compatible with Claude and Codex. | fixed, translated |
| Chip | Apple M5 Max, 40-core GPU | the fit check's facts |
| Memory | 128 GB | nominal (§3.3) |
| OS | macOS 27.2 | name and version, no build string |
| Release | Ragon 0.9.11 | the launcher's version |
| Tier | full node | §3 |
| Reading | 912 tokens/s (8,000-token prompt) | step 2 |
| Writing | 79.8 tokens/s | step 3 |
| First token | 2.3 s (2,000-token prompt) | step 1 |
| 4 streams | 36.1 tokens/s total, or absent | step 4 |
| Conversations at once | 14 | the server's plan |
| Date | 2026-12-19 | UTC date, no time |
| Line | "Measured on this machine by `ragon card`; nothing was sent anywhere." | fixed, translated |

**Never on the card, the text, the image, the JSON or the file name:** the host name, the user name, the node id, any serial number or hardware UUID, any MAC or IP address, the network name, a path, the time of day, a session or request id, the model server's address. A test runs the card with fixtures that plant all of these and fails if any appears in any output byte.

The model is not named on the card (the release implies it; product text names no other product).

### 7.5 Outputs

- **Text card**: about 12 lines of plain text, fixed width, for chat and forums.
- **Image card**: FC3. Fixed layout (1200×630, the product mark top left, the tagline under it, a 2×3 grid of numbers, chip/memory/OS/release/date line at the bottom); one embedded font with the scripts of the 20 languages; light background; the layout is a template in the crate, not drawn by hand per platform.
- **JSON**: the numbers and facts of §7.4, for the app.
- Saved to the launcher's data folder (`<data dir>/ragon/cards/ragon-card-<date>[-n].{txt,png,svg,json}`); the last 20 kept. The file name carries the date only.
- **Copy** puts the text (or the image, in the app) on the clipboard; the command line prints the text and the saved paths. No upload, no share URL, no QR code that points anywhere.

### 7.6 Comparing with the table

Under the numbers, the app (not the card image) shows the release table's row for the same chip and memory, with "your machine" beside it, so a user sees at a glance whether their node is in line. A card more than 25 % below the table's measured reading or writing adds one plain hint ("slower than measured on the same chip: is anything else using the GPU?"), never a diagnosis.

## 8. Honesty rules

1. The numbers on the card are that machine's own, measured by the test of §7.3 on that day. Nothing on the card is copied from the table.
2. Expectations in a release (fit check, installer, website, app) come only from measured rows with their committed measurement file, or from estimates that name their measured base and rule (§4). A test enforces both.
3. A comparison line is allowed only where a measured comparison table for that chip family exists, with its date, naming no other product (§4.1, FC4).
4. Unknown is said as "not measured yet", never filled in.
5. When a release changes the engine enough to move a number by more than 10 %, the row is re-measured before the release or marked with the older release it was measured on.

## 9. Tests

All tests run on stand-ins; none reads the real machine's hardware or talks to a real model server (AGENTS.md hard rule).

| Part | Test | Stand-in | Where it runs |
|---|---|---|---|
| Table | schema; every [M] cell has its measurement file; every [E] names an [M] base and a known rule; no host name or address in the measurement files; the rules block's tiers agree with §3 | the JSON | pytest, any dev box (Linux) and CI |
| `fit.sh` | one fixture directory per family and OS listed here: GB10 (Linux), AMD `gfx1151` Linux with a carve-out, M5 Max 128 on macOS 27.2, M5 Pro 64, an M5 Pro 32 and a 48 GB Mac (warning tier), M4 Pro 24 on macOS 15 (client: OS and chip generation), M2 Ultra 128 (client until the fix), an x86 Linux laptop 32 GB, a 96 GB machine (entry by rounding), disk short; each asserts tier, reason key, expectations, `--json` | `RAGON_FIT_FIXTURES` | pytest under `sh` and `dash` on Linux; the macOS fixtures also under `/bin/sh` on the macOS CI runner (`mac-preview.yml`) |
| `fit.ps1` | the same families for Windows: AMD 128 with a 96 GB carve-out (reports 32 GB), AMD 64, an NVIDIA PC, an Arm laptop; text read on Linux as `tests/test_install_ps1.py` does, and run under Windows PowerShell 5.1 in `windows.yml` with the fixtures | `RAGON_FIT_FIXTURES` | pytest on Linux; `windows.yml` on GitHub's Windows runner |
| No network | the scripts contain no network command (§6.1); `fit.sh` runs in `unshare -rn` (no interfaces) and still answers | none | pytest on Linux |
| No identifiers | fixtures plant a host name, user name, serial, MAC, IP and path; none appears in any output | fixtures | pytest; cargo test |
| Installer | `install.sh --role node` on a client-only fixture stops before any download; the fit step line appears first | fixtures, the existing installer test harness | pytest (`tests/test_release_install.py` style) |
| Website | every row of the table renders in all 20 languages; every `fc.*` key exists in every language file | the builder | pytest |
| Card protocol | a mock OpenAI-compatible server with scripted timings (fast GB10-like, slow 64 GB-like, a step that times out, a server that errors) checks each number's arithmetic, the budgets and the hard wall | a local mock server on loopback | `cargo test -p ragon-card` on a build box (never the coordinator's box) |
| Card gate | each of the five refusals of §7.2, with a fake runner lock, a fake busy metrics endpoint, low memory from a fixture, another model id | fakes | `cargo test -p ragon-card` and pytest for `ragon-admin card` |
| Image | the PNG of a fixed card is byte-identical to a golden file on Linux, and within a pixel tolerance on macOS and Windows; all 20 languages render without missing glyphs | fixed inputs | `cargo test -p ragon-card` (Linux build box), `mac-preview.yml`, `windows.yml` |
| Egress | `ragon-admin audit egress` gains a card run: under strace, the card's only connections are to the model server's loopback address; any other connect, DNS query or multicast fails the audit | the audit's own mock server | the egress audit's pytest suite; the real audit on a GB10 node in the release checklist |
| App | the button runs the command, shows refusals in the user's language, copy and save work | the app's test harness with a mocked command | the desktop app's tests |

## 10. Row plan

Rows are small enough for Ragon's `task` tool first; a row Ragon cannot finish falls back to the cheapest model that can (the owner's rule: site, docs and tests on the cheapest model). Days are working days of one lane.

### 10.1 Rows

| Row | What | Route | Days | Needs | Can start |
|---|---|---|---|---|---|
| **R1** | `release/fit-table.json` (schema 1, seed rows of §4), `release/fit-measurements/*.md` (sanitized copies), `scripts/fit_table.py check` and its tests | Ragon; fallback cheap | 1 | — | **now** |
| **R2** | `fit.sh` (macOS and Linux), probe functions with the fixture seam, text and `--json` output in English, fixtures and tests for every family of §9 | Ragon per function; fallback mid | 1.5 | R1's schema | **now** (schema fixed in §5) |
| **R3** | `fit.ps1` (Windows PowerShell 5.1), the same, plus the `windows.yml` step | Ragon; fallback mid | 1 | R1's schema | **now** |
| **R4** | installer first step: `install.sh` and `install.ps1` run the fit functions; refuse `--role node` on client-only; disk-short warning | mid | 0.5 | R2, R3 | after R2/R3 |
| **R5** | release assets: the release workflow embeds the table into `fit.sh` / `fit.ps1`, publishes them beside the installers, lists them in the signed `SHA256SUMS` | mid | 0.5 | R2, R3 | after R2/R3 |
| **R6** | website section of §6.5 in 20 languages from the table, and the `fc.*` strings | cheap | 1 | R1 | **now** (on the seed table) |
| **R7** | user docs page `Will it run on my machine?` (docs/), linking the website table and the commands | cheap | 0.25 | R2, R3 | after R2/R3 |
| **R8** | `ragon-rs/card/`: the test protocol of §7.3 against an OpenAI-compatible endpoint, the text card and JSON, the mock-server tests | mid | 2 | R1 (facts and tier code shared) | after R1 |
| **R9** | the image card (FC3): template, embedded font, PNG and SVG, golden tests | mid | 1.5 | R8 | after R8 |
| **R10** | the gate (§7.2) and `ragon card` / `ragon-admin card` | mid | 1 | R8 | after R8 |
| **R11** | the egress audit covers `ragon card` | mid | 0.5 | R10 | after R10 |
| **R12** | the app's "Speed card" button and its strings in 20 languages | cheap (strings), mid (UI) | 1 | R10 | after R10 |
| **R13** | measure the table's gaps (GB10 first token at 2K, Windows writing with the drafter, conversation counts from the servers' plans) on the measurement boxes in a day window, and add their measurement files | measurement lane | 0.5 | R1 | **now**, in a GPU day window (never the coordinator's box, never the production model server) |

Total: about 12 lane-days; on two lanes about 7 calendar days.

### 10.2 The first shippable slice: the fit check (rows R1, R2, R3, R6, then R4, R5)

R1, R2, R3 and R6 start now in parallel; R4 and R5 follow within a day. With two lanes the slice is done in about 3 working days and ships in 0.9.11 on its own: it needs no engine change and no model server. The card (R8-R12) is the second slice, also aimed at 0.9.11; if it misses the cut, the fit check ships alone and the card follows in the next release.

## 11. Sources

Internal measurement reports of 2026-11 (copied, sanitized, into `release/fit-measurements/` by R1): the Mac comparison table on the M5 Max (2026-11-30), the Metal speed on the 64 GB M5 Pro, the Windows comparison table on the `Ryzen AI Max+ 395` (2026-11-30), the M2 Ultra setup and speed (2026-11-30), the GB10 speed lanes (2026-11-21) and the 1.0 speed bars plan (2026-11-23), the paged fair test on a GB10 (2026-11-30), the Metal paged-KV estimate (2026-11-30, the 32 and 48 GB verdicts).
