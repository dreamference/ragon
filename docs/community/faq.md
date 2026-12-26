# FAQ

## Hardware and setup

### Is a DGX Spark needed? {#do-i-need-a-gb10}

A DGX Spark or a compatible 128 GB machine runs the model. Full node support is available on **Linux on AMD Ryzen AI Max** (64 GB+, [setup guide](../nodes/amd-linux.md)); the **Apple silicon Mac node** (M5 Max and M5 Pro, 64 GB+) and the **Windows 11 node on AMD Ryzen AI Max** (64 GB+) are also available as nodes. Machines with **32 GiB** of memory run the client (starting `ragon-serve` on a 32 GiB Windows or AMD host is refused in plain words). Any Linux (Intel/AMD or Arm), macOS (Apple silicon or Intel) or Windows 11 PC can connect as a client ([Installation](../get-started/installation.md#6-optional-your-laptop-as-a-client)).

### What is needed besides the machine? {#what-do-i-need-besides-the-machine}

The OS it ships with (DGX OS 7, or Ubuntu 24.04 where the vendor offers it), Docker with the NVIDIA Container Toolkit, Python 3 and Git. On plain Ubuntu, `ragon-admin host check` tells you what is missing. See [Prerequisites](../get-started/installation.md#prerequisites).

### Which model does it run?

By default Qwen3.8-27B with a 262K-token context. The registry and how to change the model are on [Model server](../models/overview.md).

## Cost and accounts

### Is it really free?

Yes. Ragon is open source under the AGPL, and the model's weights are free. Your only running cost is the electricity.

### Is an account needed? {#do-i-need-an-account}

No cloud account. Your own nodes do ask you to sign in: one node, the primary, keeps the accounts. See [Accounts](../nodes/accounts.md).

## Privacy

### Does anything ever reach the internet?

Only what you or the agent asks for, such as a web search. [Privacy & security](../reference/privacy.md#what-reaches-the-network-and-when) lists every case. With `/airgapped on`, the agent's sandboxed commands have no network, and web search and page fetch are off. It does not turn off everything: [see what the air gap does not cover](../reference/privacy.md#air-gapped-sessions).

### Does `/airgapped on` work on a Mac?

Yes, enforced by macOS's own sandbox, with one difference: there the level is set when `ragon` starts (`ragon airgapped default on`, then restart), not switched inside a running session.

!!! warning
    A search query is written by the model and can contain fragments of your context. Use `/airgapped on` when nothing may leave the machine.

## Night Shift and messengers

### <span id="can-night-shift-change-m&#121;-main-branch"></span>Can Night Shift change the main branch? {#can-night-shift-change-main-branch}

No. Each task runs in its own git branch and worktree; nothing is merged, pushed or rebased. See [Night Shift](../night-shift/overview.md).

### Are the phone messengers on after install?

No. Every messenger is off by default, and installing or updating Ragon turns none of them on. See [Phone messengers](../apps/messengers/overview.md).

## Problems

### Found a bug, or something the egress audit flagged? {#i-found-a-bug-or-something-the-egress-audit-flagged}

Please [open an issue](https://github.com/dreamference/ragon/issues). Security problems go through the [security policy](https://github.com/dreamference/ragon/blob/main/SECURITY.md) instead. See also [Troubleshooting](../terminal/troubleshooting.md).
