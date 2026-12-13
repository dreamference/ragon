# Nodes

A **node** is a machine that serves Ragon's model. Every other computer that uses it is a **client**.

!!! note "Node platforms in 0.9.9.2 and 0.9.10"
    0.9.10 is coming in December 2026; until it is tagged, the release installer installs 0.9.9.2, where a node is an **NVIDIA DGX Spark** (or a compatible 128 GB machine). <span class="new-0910">New in 0.9.10</span> adds node support on **Apple silicon Macs** (M5 Max and M5 Pro, 64 GB+, a preview installed with `RAGON_MAC_NODE_PREVIEW=1`), **Windows 11 on AMD Ryzen AI Max** (64 GB+, in final testing), and **Linux on AMD Ryzen AI Max** (64 GB+, in final testing). Machines with **32 GiB** of memory are client-only and are refused in plain words if `ragon-serve` is started on them.

| Node platform | Memory tiers | Engine & capabilities | Status |
| --- | --- | --- | --- |
| **NVIDIA DGX Spark and compatible machines** | 128 GB unified | `ragon-serve` (CUDA) and SGLang fallback; text, structured JSON output and image input | Available in 0.9.9.2 |
| **Apple silicon Mac** (M5 Max, M5 Pro) | 64 GB entry · 128 GB full | `ragon-serve` (Metal, native), Q4 projections and Neural Engine by default; HTTP 400 image refusal in 0.9.10 (image input arrives in 0.9.11); structured output in final testing | <span class="new-0910">New in 0.9.10</span> (preview, installed with `RAGON_MAC_NODE_PREVIEW=1`) |
| **Windows 11 on AMD Ryzen AI Max+ 395** | 64 GB entry · 128 GB full | `ragon-serve.exe` (HIP, native under `ragon-node`); text and structured output; HTTP 400 image refusal | <span class="new-0910">New in 0.9.10</span> (in final testing) |
| **Linux on AMD Ryzen AI Max+ 395** (Ubuntu 24.04) | 64 GB entry (36–40 GB carve-out) · 128 GB full (64 GB carve-out) | `ragon-serve-hip` container; text and structured output; HTTP 400 image refusal | <span class="new-0910">New in 0.9.10</span> ([setup guide](amd-linux.md), in final testing) |

A client finds its node by itself on your network. You can also name one with `RAGON_NODE=<host>` or `ragon node use <name>`, and `ragon node list` shows what it found.

- **[Connect from another computer](connect.md)**: a laptop, a second node, or a node set up from far away.
- **[Accounts](accounts.md)**: every node asks you to sign in; one node, the primary, keeps the accounts.
- **[Away from home](remote.md)**: reach your node from anywhere without opening a port on your router.
- **[Monitoring](monitoring.md)**: the node watches its own model server, memory, disk, GPU, power and services, and sends fleet notices to admin bridges (<span class="new-0910">New in 0.9.10</span>).
- **[Linux on AMD Ryzen AI Max](amd-linux.md)**: <span class="new-0910">New in 0.9.10</span> setup, kernel and firmware memory setting, host-memory check and troubleshooting.
- **[Troubleshooting](troubleshooting.md)**: where to look when something does not work.
