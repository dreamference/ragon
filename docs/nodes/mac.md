# Apple silicon Mac

Run the model on your own Mac with an **M5 Max** or **M5 Pro** and 64 GB or more of memory, so your other computers can use it.

See every step first, then install:

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash -s -- --role node --dry-run
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash -s -- --role node
```

On a new Mac the installer first asks **Is this the first Ragon machine here?** Press Enter for a first machine. **Add to my cluster** offers to switch SSH on, lists the [primaries](connect.md) on your network and asks the one you choose to take this Mac in; its admin [approves](connect.md#pairing-by-request). If there is no primary on the network, it offers to make this the first machine instead, with or without SSH. If the install stops before that, run it again: it goes on with your answer. If the installer could not ask, the desktop app does at its first start, and shows the command to run on the primary. It asks again at each start until the primary has added this Mac or you choose **First machine**.

Then run `ragon` on another computer on your network; it finds the Mac. To use a Mac only as a client, leave out `--role node`.

!!! warning "Use a Mac node on a trusted network only"
    A Mac node has no sign-in: anyone on the same network can use its model. See [On your local network](#on-your-local-network).

## Supported hardware and memory tiers

| Item | Requirement |
| --- | --- |
| Chip | **M5 Max** or **M5 Pro** for full speed. **M2**, **M3** and **M4** with at least 48 GB are **untested**: the installer says so and asks you to confirm ([Untested chips](#untested-chips)). M1 Macs can only be clients |
| Memory | **64 GB** (entry tier) or **128 GB** (full tier) |
| 48 GB Macs (M2 or later; M2, M3 and M4 are untested) | Work as an entry node, with a warning from the fit check and the installer: the model fits, but there is little room for a long conversation |
| macOS | 27.2 or newer |
| Macs below 36 GB | The installer and `ragon server` start with a clear warning: expect one short conversation at a time, and refused requests while other apps use memory |

To check a Mac before downloading the model ([Will it run on your machine?](../get-started/will-it-run.md)):

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/fit.sh | sh
```

## What the installer does

It checks the chip, macOS version, memory, FileVault and Remote Login, then asks for your password once and sets up:

- the model server, checked against the release's signed checksums, under `/usr/local/lib/ragon`. Builds without an Apple Developer ID use ad hoc signing and skip notarisation;
- a hidden account, `_ragon`, with no password and no shell, and its folder `/Library/Application Support/Ragon/node`;
- the model, about 22 GB. A stopped download resumes when you run the install again (`--no-model` skips it);
- a background service, `ai.dreamference.ragon-node`, that starts at every boot. With FileVault on, it waits until someone unlocks the disk;
- a node id, so the Mac announces itself on your network (`--no-advertise` turns that off; such a Mac works alone, and needs a run of the installer without that option before it can be added to a cluster).

At its end it says which power settings a node needs (no sleep on mains power, a start after a power cut, waking for the network), what they are now, and asks once. It writes the old values down and changes them only after you type `yes`; `ragon uninstall --node` puts them back, except one that you changed since. An installation that nobody watches changes none of them unless you add `--host-setup`. To do it later, run `sudo /usr/local/lib/ragon/bin/ragon server setup`, or add `--plan` to only see the report; `--restore` puts the old values back while the node stays.

[Node pairing](connect.md#pairing-by-request) is off by default. To try it, set `node_pairing_v2 = true` under `[features]` in `~/.config/dreamference/config.toml`. The installer reads this setting with the `python3` on your PATH. If that Python is older than 3.11, write the setting exactly as shown, on a line of its own under `[features]`. On an interactive Mac node install, it can ask to start macOS Remote Login (SSH) using the Mac's existing account permissions. With Remote Login on, it then offers to ask an existing primary to pair with this Mac; `ragon node request` does the same later ([A Mac or Windows node](connect.md#pairing-request-mac-windows)).

If you enabled Remote Login through the installer, run `bash install.sh --role node --undo-remote-login` from the Mac's local terminal to restore it to off. Run it as your own user, without `sudo`; it asks for the administrator password itself. You can also use **System Settings > General > Sharing > Remote Login**, including when macOS denies the installer permission to change the setting.

## On your local network

The model listens on port 8000 on your local network. The node announces itself with Bonjour, so `ragon` on your other computers finds it, or you name it as `http://<mac-name>.local:8000`.

A Mac node has nothing in front of the model: no sign-in, no API key, no HTTPS and no per-person request count. It stays open on a network marked public. The exception is a Mac node that was paired with a cluster's primary: its model then answers only the Mac itself and that primary, and any other computer gets an error that names the primary. Pair it with an account that is an administrator of the Mac. On a network you do not trust, stop the node (`sudo launchctl bootout system/ai.dreamference.ragon-node`), or turn on the macOS firewall with incoming connections blocked and install with `--no-advertise`. A DGX Spark node differs: it has a model gate on port 8000, which by default also serves a request that brings no sign-in or key.

## What works

- **Fast serving on the Mac's GPU** (`ragon-serve`, Metal), with no container or virtual machine. Coding answers use speculative decoding.
- **4-bit projections by default.** Set `RAGON_METAL_PROJ=fp8` for the full format.
- **The Neural Engine** helps read long prompts. Set `RAGON_METAL_ANE=0` to use the GPU only.
- **The same tools**: `ragon`, the desktop app, `ragon server start|stop|status` and node discovery. Other computers can [connect](connect.md) to a standalone Mac node on a trusted network. After pairing, they connect through the primary.
- **Sessions sized to your memory.** A 64 GB Mac (64 GB entry-tier) runs two conversations of 131K tokens; a 128 GB Mac runs four. When memory runs short the server answers `503` and asks the client to retry, and recovers when the pressure is gone.
- Structured output is off by default on the Mac. Speed is the same with it on.

How fast it is: [Mac node speed](mac-speed.md).

## Mac node limitations

- **Images.** A request with an image gets an HTTP 400 error. Send text and code, or use a DGX Spark node.
- **Network audit.** The audit (`ragon-admin audit egress` on Linux, `ragon audit egress` on Windows) runs on those two systems only, so a Mac node has no machine-checked proof that it opens no outside connection.
- **Sign-in.** See [On your local network](#on-your-local-network).
- **`ragon web` on a Mac by itself.** The web UI asks for a Ragon account, and a Mac node keeps no accounts, so nobody can sign in there. On the Mac use `ragon` in a terminal. If the Mac belongs to a [primary](accounts.md), open the web UI of the primary.
- **Other node services.** Model sync, Night Shift and the private Git server do not run on a Mac node. Web search, image search and speech-to-text do ([sidecars](mac-sidecars.md)).

## Untested chips: M2, M3 and M4 {#untested-chips}

M2, M3 and M4 with at least 48 GB can be nodes, but these chips are **untested**: the model has yet to be run on them, so a node may be slow, give wrong answers or not start.

- The installer asks once, `Install the node on this untested chip? [y/N]`, and installs nothing without a yes. With no terminal to ask on it refuses, unless you add `--accept-untested-chip`.
- Afterwards `ragon server status` prints a line such as `chip: Apple M4 Pro (untested chip)`, and the Admin dashboard shows `untested chip` beside the GPU.

## Older Macs {#slower-mode}

A Mac node needs an Apple M2 or later chip. M1 can be a client. On M2, M3 and M4 the installer selects **Older-Mac mode**, which caps context at 64K tokens by default.

The node runs in one of four modes, set when it is installed:

| Mode | What it does |
| --- | --- |
| `standard` | Serves the memory's recipe: as many conversations at once as its tier plans (two from 64 GB) and its full context. |
| `older` | `standard` with the context capped at **64K tokens**. |
| `slower` | `older`, serving **one conversation at a time**: a second conversation waits for the first instead of sharing the GPU with it, so each answer comes at the speed of one conversation. |
| `slower-fp8` | `slower`, with the projection weights kept in FP8 as shipped (`RAGON_METAL_PROJ=fp8`) instead of the Mac's 4-bit format. |

The release decides which mode the installer gives older chips (today: `older`); an M5 always installs `standard`. To choose the mode yourself, set `RAGON_MAC_MODE` for the installer; the node keeps it until you install again:

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | RAGON_MAC_MODE=slower bash -s -- --role node
```

`ragon server run|install|start` read the same variable (`standard`, `older` or `slower`) when you run the node by hand.

What you see:

- **The installer** prints `⚠️  Older-Mac mode: this Mac is older Apple silicon, so conversations are limited to 64K tokens of context (older)` in its checks (the `slower` modes add ", and it serves one conversation at a time (a second one waits for the first)"), and names the mode in the node daemon's line.
- **`ragon`** on any computer that uses the node prints, when a session starts: `Older-Mac mode: the node's Mac is older Apple silicon, so conversations are limited to 64K tokens of context and answers come more slowly than on an M5.` (the cap is the engine's reported `max_model_len`, else `context_length`, in its `/model_info`; in the `slower` mode the line continues ", and it serves one conversation at a time (a second one waits for the first)."). The label comes from what the node's engine reports it runs (`gpu_path` `fallback` in its `/model_info`), never from the chip's name, so an engine that does not report it shows no label.
- **`ragon web` and the desktop app** show the same label beside the node's name ("Older-Mac mode: 64K context", with ", one conversation at a time" in the `slower` modes; the full sentence on hover), from the file the launcher leaves once it has asked the node (the app reads it after the server has answered, and drops the last start's label first); nothing is shown on a node that does not report it.

No speed or quality figure is claimed for M2, M3 and M4 Macs.

## Troubleshooting {#troubleshooting}

### A Mac with 32 GiB starts small, with a warning

The fit check counts an M5 Mac below 48 GB as **Client only**. From 32 GB to below 48 GB you can still install it as a node by hand, for one short conversation at a time, and the installer says so. Below 32 GB the model does not fit, so neither offers this. A Mac below 36 GB is not refused: the installer and `ragon server` print the small-memory warning, and `ragon-serve` starts one session at a context that fits alongside macOS (expect one short conversation at a time, and requests answered `503` while other apps use memory). It exits with status `3` and one plain sentence only when even that does not fit, for example while other apps hold the memory for the whole start wait, or when you ask for more sessions or context than the memory holds. For everyday use, use such a Mac as a client connected to a 64 GB+ node ([Installation](../get-started/installation.md#install-macos)).

### An image request fails with an HTTP 400 error

The Metal backend serves text requests only and refuses image attachments with an HTTP 400 error (`"images are not supported on the Metal backend"`).

### Check or restart the local model server

```bash
ragon server status
ragon server start
```

## Related pages

- [System requirements](../get-started/system-requirements.md)
- [Will it run on your machine?](../get-started/will-it-run.md)
- [Installation](../get-started/installation.md)
- [Node troubleshooting](troubleshooting.md)
