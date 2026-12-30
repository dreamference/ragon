# FAQ

Short answers about hardware, cost, privacy and Night Shift.

## Hardware and setup

### Is a DGX Spark needed? {#do-i-need-a-gb10}

To run the model, you need a node: a DGX Spark or a compatible 128 GB machine, a computer with
AMD Ryzen AI Max (128 GB on Linux, 64 GB or more on Windows 11), or an Apple silicon Mac with M5 Max or M5 Pro
(64 GB or more). See [Nodes](../nodes/overview.md).

Any Linux, macOS or Windows 11 computer can connect to your node as a
[client](../nodes/connect.md), including one with 32 GB of memory.

### What is needed besides the machine? {#what-do-i-need-besides-the-machine}

On a DGX Spark: the system it ships with, Docker with the NVIDIA Container Toolkit, Python 3 and Git.
On plain Ubuntu, `ragon-admin host check` tells you what is missing. Other platforms are listed under
[Installation](../get-started/installation.md).

### Which model does it run?

Qwen3.8-27B by default, with a 196,608-token context by default (up to 262K). See [Model server](../models/overview.md) to change it.

## Cost and accounts

### Is it really free?

Yes. Ragon is open source under the AGPL, and the model's weights are free. Your only running cost is the electricity.

### Is an account needed? {#do-i-need-an-account}

No cloud account. Your own nodes do ask you to sign in: one node, the primary, keeps the accounts. See [Accounts](../nodes/accounts.md).

## Privacy

### Does anything ever reach the internet?

Only what you or the agent asks for, such as a web search. [Privacy & security](../reference/privacy.md#what-reaches-the-network-and-when) lists every case. With `/airgapped on`, the agent's sandboxed commands have no network, and web search and page fetch are off. It does not turn off everything: [see what the air gap does not cover](../reference/privacy.md#air-gapped-sessions).

!!! warning
    A search query is written by the model and can contain fragments of your context. Use `/airgapped on` when nothing may leave the machine through built-in web tools on Linux or on Windows with the elevated sandbox set up. On a Mac, [set the air gap at launch](#does-airgapped-on-work-on-a-mac).

### Can the page be opened from the internet?

It is off unless switched on. If it is on, anyone with the address and a password reaches the sign-in page, the node's chat and work threads, the admin pages and Full Access. Read [The page on the internet](../nodes/public-page.md) first.

### Can the air gap be used on a Mac? {#does-airgapped-on-work-on-a-mac}

Yes. Run `ragon airgapped default on` in your shell and restart Ragon. The macOS sandbox sets network access at launch. Enter `/airgapped` in the session to check the level.

## Night Shift and messengers

### <span id="can-night-shift-change-m&#121;-main-branch"></span>Can Night Shift change the main branch? {#can-night-shift-change-main-branch}

No. Each task runs in its own git branch and worktree; nothing is merged, pushed or rebased. See [Night Shift](../night-shift/overview.md).

### Are the phone messengers on after install?

No. Every messenger is off by default, and installing or updating Ragon turns none of them on. See [Phone messengers](../apps/messengers/overview.md).

## Problems

### Found a bug, or something the egress audit flagged? {#i-found-a-bug-or-something-the-egress-audit-flagged}

Please [open an issue](https://github.com/dreamference/ragon/issues). Security problems go through the [security policy](https://github.com/dreamference/ragon/blob/main/SECURITY.md) instead. See also [Troubleshooting](../terminal/troubleshooting.md).
