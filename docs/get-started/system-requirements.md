# System requirements

Ragon runs the model on a machine called a node. Any other computer can use Ragon as a client that connects to a node.

## What you need

| Machine | Memory | Operating system | Free disk (default model) |
| --- | --- | --- | --- |
| **NVIDIA DGX Spark** and compatible machines | **128 GB** unified (full tier) | DGX OS 7 (Ubuntu 24.04) | 44 GB |
| **Apple silicon Mac**: M5 family at full speed, measured on M5 Max and M5 Pro (a node needs M2 or later; M2, M3 and M4 with at least 48 GB are untested) | **64 GB** entry tier · **128 GB** full tier (48 GB works, with little room for a long conversation) | macOS 27.2 or newer | 44 GB |
| **AMD Ryzen AI Max+ 395** (Radeon 8060S, `gfx1151`), x86-64 | **64 GB** entry tier (Windows 11 only) · **128 GB** full tier | Ubuntu 24.04 or Windows 11 | 44 GB |
| **Any other computer** (client only) | none for the model | Linux (`arm64`, `x86-64`), macOS (Apple silicon and Intel), Windows 11 (`x64`, `arm64`) | small |

Compatible DGX Spark machines (Acer Veriton GN100, ASUS Ascent GX10, Dell Pro Max with NVIDIA Grace Blackwell, Gigabyte AI TOP ATOM, HP ZGX Nano, Lenovo ThinkStation PGX, MSI EdgeXpert) use the same NVIDIA chip as the DGX Spark and ship with DGX OS 7. The disk figure is the free disk the fit check asks for before it reports a node (source: `release/fit-table.json`; the default model's weights are 21.9 GB); [Will it run on your machine?](will-it-run.md) checks your free disk for you.

See [how to install a node](installation.md#install-node), [Apple silicon Mac](../nodes/mac.md) for the Mac node guide and benchmarks, and [Linux on AMD Ryzen AI Max](../nodes/amd-linux.md) for the Linux AMD setup guide (including the firmware graphics memory setting it needs).

## Memory tiers and 32 GiB refusal

Every node platform uses the same 64 GB entry and 128 GB full memory tiers for the default 27B model, except Linux on AMD Ryzen AI Max, where a 64 GB machine is a client only:

- **128 GB (full node):** runs the model with headroom for parallel conversations at the default 196,608-token context (up to 262,144 maximum).
- **64 GB (entry node):** runs the same model at the same single-conversation speed, with fewer conversations at once.
- **32 GiB and below (client only in `fit.sh`):** the default model's weights (21.9 GB) plus a full session and the system reserve require more than 32 GiB, so [the fit check](will-it-run.md) reports **Client only** below 64 GB on every platform, except a 48 GB Mac with an M2 or later chip (M2, M3 and M4 are untested), which is an entry node with a warning. On Linux and Windows, starting `ragon-serve` directly on a 32 GiB host exits (code 3) with a plain-words message naming the machine's memory, the system reserve kept free, and the GiB the model needs. An Apple M5 Mac below 48 GB is also **Client only** in the fit check. From 32 GB to below 48 GB it can still be installed as a node by hand, for one short conversation at a time: when nothing else refuses the Mac, the fit check and `install.sh --role node` say so. Below 32 GB neither says so. On an Apple M5 Mac below **36 GB**, `install.sh --role node` and `ragon server` are not refused: they start with a clear small-memory warning (expect one short conversation at a time, and requests refused while other apps use memory), refusing only if macOS does not report a memory size or even one short session cannot fit in available memory ([Apple silicon Mac](../nodes/mac.md)).

## Connect to a node as a client

The client runs on **Linux** (`arm64` and `x86-64`), **macOS** (Apple silicon and Intel) and **Windows 11** (`x64` and `arm64`). The macOS, Windows and `amd64` Linux desktop packages are unsigned previews. There is
no model memory requirement for the client because the node runs the model. See [installation instructions for your platform](installation.md#install-a-release).

## Check how much memory you have

- **macOS** — Choose **About This Mac** from the Apple menu and look for **Memory**, or run `sh ./fit.sh` ([Will it run on your machine?](will-it-run.md)).
- **Windows** — Open **Task Manager**, choose **Performance**, then **Memory**, or in PowerShell download the fit check with `irm https://github.com/dreamference/ragon/releases/latest/download/fit.ps1 -OutFile fit.ps1` and run it from the same folder with `powershell -ExecutionPolicy Bypass -File .\fit.ps1`.
- **Linux** — Run `free -g` and read the `total` column on the `Mem:` row. On an AMD Ryzen AI Max machine,
`free -g` leaves out the memory reserved for the GPU: see [Linux on AMD Ryzen AI Max](../nodes/amd-linux.md#check-the-memory).

## Use a machine with less memory

Use Ragon as a client and [connect to a node on another machine](../nodes/connect.md).
