# Nodes

One machine in your office or home runs the model, and every other computer you own uses it. That machine is a **node**; the others are **clients**.

Set up the node, then run `ragon` on any other computer on the same network. It finds the node by itself:

```bash
ragon-admin node enable     # on the node, once
ragon                       # on the other computer
```

See [Connect from another computer](connect.md) for what `node enable` opens up.

## What can be a node

A node needs 64 GB of memory or more. Smaller machines, including 32 GiB ones, are clients, with two Mac exceptions: a 48 GB Mac with an Apple M2 or later chip is an entry node with a warning, with M2, M3 and M4 untested, and an Apple M5 Mac with 32 GB to below 48 GB can be set up by hand ([Apple silicon Mac](mac.md)).

| Node platform | Memory tiers | Engine & capabilities | Status |
| --- | --- | --- | --- |
| **NVIDIA DGX Spark and compatible machines** | 128 GB unified | `ragon-serve` (CUDA, structured JSON output off by default) or SGLang (with structured JSON output); text and image input | Available |
| **Apple silicon Mac** (M5 Max, M5 Pro) | 64 GB entry · 128 GB full | `ragon-serve` (Metal); text; no image input yet | Available |
| **Windows 11 on AMD Ryzen AI Max+ 395** | 64 GB entry · 128 GB full | `ragon-serve.exe`; text and structured output; no image input | Available |
| **Linux on AMD Ryzen AI Max+ 395** (Ubuntu 24.04) | 128 GB full (64 GB carve-out); 64 GB is client only | `ragon-serve-hip` container; text and structured output; no image input | Available ([setup guide](amd-linux.md)) |

## More

If your network blocks discovery, name your primary once with `ragon login --primary <name or address>`. `ragon node list` shows what was found.

- **[One address for all your machines](one-address.md)**: how several machines work as one, and which address to use.
- **[Manage a cluster](manage-cluster.md)**: the state of each node, why a node gets no requests, drain, and limits on sessions.
- **[Connect from another computer](connect.md)**: a laptop, a second node, or a node set up from far away.
- **[Air gap](air-gap.md)**: keep the agent off the internet, and check what reaches the network.
- **[Accounts](accounts.md)**: every node asks you to sign in; one node, the primary, keeps the accounts and serves the web UI.
- **[Away from home](remote.md)**: reach your node from anywhere without opening a port on your router.
- **[Monitoring](monitoring.md)**: the node watches its own model server, memory, disk, GPU, power and services, and sends fleet notices to admin bridges.
- **[Linux on AMD Ryzen AI Max](amd-linux.md)**: setup, kernel and firmware memory setting, host-memory check and troubleshooting.
- **[Troubleshooting](troubleshooting.md)**: where to look when something does not work.
