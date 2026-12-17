# System requirements

You can run the AI model on a supported machine or use Ragon as a client that connects to another
machine running the model. The machine that runs the model is called a node.

!!! note "Release version today"
    0.9.10 was released in December 2026, and the installer installs it. It runs the model on DGX Spark and compatible machines. Platforms and memory rules new in 0.9.10 carry <span class="new-0910">New in 0.9.10</span> below.

## Run the model today (0.9.9.2)

Ragon runs the model on **DGX Spark and compatible machines with 128 GB of unified memory**.
Compatible machines use the same NVIDIA chip and ship with DGX OS 7, based on Ubuntu version 24.04.
They include the Acer Veriton GN100, ASUS Ascent GX10, Dell Pro Max with NVIDIA Grace Blackwell,
Gigabyte AI TOP ATOM, HP ZGX Nano, Lenovo ThinkStation PGX and MSI EdgeXpert.

See [how to install a node](installation.md#install-node).

## Run the model on more machines

<p><span class="new-0910">New in 0.9.10</span> 0.9.10 was released in December 2026 and adds full node support on Linux on AMD Ryzen AI Max; the Apple silicon Mac and Windows 11 nodes come in 0.9.10.1, about a week after 0.9.10:</p>

| Platform | Hardware | Memory tiers | Images & structured output in 0.9.10 |
| --- | --- | --- | --- |
| **macOS** (node in 0.9.10.1) | Apple silicon **M5** family (**M5 Max** and **M5 Pro** at 64 GB+; `fit.sh` and `install.sh` accept any Apple M5 on macOS 27.2 or newer, while M1–M4 with at least 48 GB are accepted on the slower fallback; M5: full speed; older Apple silicon with enough memory: supported, slower (proven on M2 Ultra; other chips expected, not proven)) | **64 GB** entry tier · **128 GB** full tier | Image requests refused with HTTP 400 (image input arrives in 0.9.11); structured JSON output off by default on macOS in 0.9.10 |
| **Windows 11** (node in 0.9.10.1) | **AMD Ryzen AI Max+ 395** with Radeon 8060S (`gfx1151`), x86-64 | **64 GB** entry tier · **128 GB** full tier | Structured output supported; image requests refused with HTTP 400 |
| **Linux** (Ubuntu 24.04) | **AMD Ryzen AI Max+ 395** with Radeon 8060S (`gfx1151`), x86-64 | **64 GB** entry tier (36–40 GB firmware carve-out) · **128 GB** full tier (64 GB carve-out) | Structured output supported; image requests refused with HTTP 400 |

See [Apple silicon Mac](../nodes/mac.md) for the Mac node guide and benchmarks, and [Linux on AMD Ryzen AI Max](../nodes/amd-linux.md) for the Linux AMD setup guide (including the firmware graphics memory setting it needs).

## Memory tiers and 32 GiB refusal

<span class="new-0910">New in 0.9.10</span> Every node platform uses the same 64 GB entry and 128 GB full memory tiers for the default 27B model:

- **128 GB (full node):** runs the model with headroom for parallel conversations at the default 196,608-token context (up to 262,144 maximum).
- **64 GB (entry node):** runs the same model at the same single-conversation speed, with fewer conversations at once.
- **32 GiB and below (client only in `fit.sh`):** the default model's weights (21.9 GB) plus a full session and the system reserve require more than 32 GiB, so [the fit check](will-it-run.md) reports **Client only** below 64 GB on every platform. On Linux and Windows, starting `ragon-serve` directly on a 32 GiB host exits (code 3) with a plain-words message naming the machine's memory, the system reserve kept free, and the GiB the model needs. On an Apple M5 Mac below **36 GB**, `install.sh --role node` and `ragon server` are not refused: they start with a clear small-memory warning (expect one short conversation at a time, and requests refused while other apps use memory), refusing only if macOS does not report a memory size or even one short session cannot fit in available memory ([Apple silicon Mac](../nodes/mac.md)).

## Connect to a node as a client

The client runs on **Linux** (`arm64` and `x86-64`), **macOS** (Apple silicon and Intel) and **Windows 11** (`x64` and `arm64`). The macOS and Windows desktop packages are unsigned previews (`amd64` Linux desktop co-install is <span class="new-0910">New in 0.9.10</span>). There is
no model memory requirement for the client because the node runs the model. See [installation instructions for your platform](installation.md#install-a-release).

## Check how much memory you have

- **macOS** — Choose **About This Mac** from the Apple menu and look for **Memory**, or run `sh ./fit.sh` ([Will it run on your machine?](will-it-run.md)).
- **Windows** — Open **Task Manager**, choose **Performance**, then **Memory**, or run `.\fit.ps1`.
- **Linux** — Run `free -g` and read the `total` column on the `Mem:` row. On an AMD Ryzen AI Max machine,
`free -g` leaves out the memory reserved for the GPU: see [Linux on AMD Ryzen AI Max](../nodes/amd-linux.md#check-the-memory).

## Use a machine with less memory

Use Ragon as a client and [connect to a node on another machine](../nodes/connect.md).
