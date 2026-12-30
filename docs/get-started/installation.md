# Installation

Ragon runs AI on your own machine: no cloud account is needed. Pick your system below. Each section has
one command, what happens next, and the first command to run.

!!! info "Before you paste a command"
    - **Signed checksums.** `install.sh` and `install.ps1` verify an Ed25519 signature on the release's
      `SHA256SUMS` and refuse a release that is not signed.
    - **Read the script first.** Open [install.sh](https://github.com/dreamference/ragon/releases/latest/download/install.sh) or [install.ps1](https://github.com/dreamference/ragon/releases/latest/download/install.ps1)
      in your browser. To check a release by hand, see [Checking a release by hand](#checking-a-release-by-hand).
    - **No cloud account, no telemetry by default.** See [what reaches the network](../reference/privacy.md).

## Install a release {#install-a-release}

### The node: DGX Spark and compatible machines {#install-node}

The node serves the model: Ragon's server and the model, about 22 GB of weights, with 44 GB of free disk
recommended by the fit check. Run this on the DGX Spark or a
compatible machine (the Acer Veriton GN100, ASUS Ascent GX10, Dell Pro Max with NVIDIA Grace Blackwell, Gigabyte AI TOP ATOM, HP ZGX Nano, Lenovo ThinkStation PGX or MSI EdgeXpert).

``` { .bash .install-cmd }
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash -s -- --role node
```

What happens next:

1. The installer asks one question: **First machine** or **Add to my cluster**. Press Enter for the first; the second is for [one more machine](../nodes/connect.md#install-one-more).
2. It may ask for your sudo password once, before anything is downloaded.
3. It downloads the model, about 22 GB of weights, and starts serving it.
4. Then run this in a project: `cd ~/project && ragon`

### Linux: the client and desktop app {#install-linux}

The client is the terminal app, with the desktop app beside it. It finds your node on the network.

A fresh Ubuntu or Debian lacks some of the programs Ragon needs. Install them first:

```bash
sudo apt install curl git bubblewrap ripgrep
```

`curl` downloads the installer, `git` shows you what changed, `bubblewrap` is the sandbox for the agent's
commands (without it, each command asks to run outside the sandbox), and `ripgrep` searches your code.

``` { .bash .install-cmd }
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash -s -- --role client
```

What happens next:

1. The installer installs the terminal client and the desktop app. (`--no-app` leaves the desktop app out.) It ends with a line about a node: if you have one, `ragon` finds it.
2. If it says that `~/.local/bin` is not on your `PATH`, run the line it prints and open a new terminal.
3. Then run this in a project: `cd ~/project && ragon`

### macOS: the client and desktop app {#install-macos}

The client is the terminal app, with the desktop app beside it. It finds your node on the network.

``` { .bash .install-cmd }
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash -s -- --role client
```

What happens next:

1. The installer installs the terminal client and the desktop app. (`--no-app` leaves the desktop app out.) It ends with a line about a node: if you have one, `ragon` finds it.
2. Then run this in a project: `cd ~/project && ragon`

### Windows: the client and desktop app {#install-windows}

!!! warning "Preview"
    Windows builds are not code-signed yet, so Smart App Control must be off.

``` { .powershell .install-cmd }
irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1 | iex
```

What happens next:

1. The installer installs the client and the desktop app in your user folder, then sets up the command sandbox, node-discovery firewall rules and egress audit. It asks once for Administrator rights in an interactive session that needs elevation. `-NoSandbox` skips the setup step, and `-NoApp` leaves the desktop app out.
2. Then run these commands in PowerShell, replacing `~/project` with your project folder:

    ```powershell
    Set-Location ~/project
    ragon
    ```

### Mac, Windows and AMD nodes {#install-coming}

Besides the DGX Spark, Ragon serves the model from an Apple silicon Mac, a Windows 11 PC or an Ubuntu 24.04 machine on AMD Ryzen AI Max, installed as below.

Before installing a node, you can check your hardware offline with `fit.sh` or `fit.ps1`: see [Will it run on your machine?](will-it-run.md). Linux and Windows machines with **32 GiB** of memory are client-only; starting the model server there exits with a plain-words refusal naming the installed memory, the host reserve and what the model requires. A 48 GB Mac with an Apple M2 or later chip is an entry node with a warning, with M2, M3 and M4 untested, and an Apple M5 Mac with 32 GB or more can be set up by hand (below 36 GB it starts with a warning); see [Apple silicon Mac](../nodes/mac.md).

- **Apple silicon Mac node**: a Mac mini, Mac Studio or MacBook Pro with an **Apple M2 or later** chip, macOS 27.2 or later and **48 GB or more of unified memory** can install with `install.sh --role node` (64 GB entry tier, 128 GB full tier). M2, M3 and M4 are untested. The installer shows the notice and asks you to confirm. On M5 and later the engine runs at full speed on Metal with Q4 projections and the Neural Engine enabled by default. An M5 from 32 GB can be set up by hand. Structured JSON output is off by default on Metal, and image requests get an HTTP 400 response. M1 Macs can only be clients. See [Apple silicon Mac](../nodes/mac.md) and [Nodes overview](../nodes/overview.md).
- **Windows 11 on AMD Ryzen AI Max node**: a Windows 11 x64 PC with an **AMD Ryzen AI Max+ 395** (Radeon 8060S) and **64 GB or more of memory** (128 GB full tier) installs the node service and native HIP `ragon-serve.exe` in an elevated PowerShell window (Smart App Control must be off, and image requests are refused with an HTTP 400 error):

    ```powershell
    irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1 -OutFile install.ps1
    powershell -ExecutionPolicy Bypass -File .\install.ps1 -Role node
    ```

- **Linux on AMD Ryzen AI Max node**: an Ubuntu 24.04 x86-64 machine with an **AMD Ryzen AI Max+ 395** and **128 GB of memory** (with the firmware graphics memory carve-out set to **64 GB**, never `Auto`; a 64 GB machine is a client only) installs with `--role node`. Read its setup guide first: [Linux on AMD Ryzen AI Max](../nodes/amd-linux.md).

## Updating a release {#updating-a-release}

`ragon update` replaces the programs: `ragon`, its helpers (`ragon-search`, `ragon-fetch`, `ragon-code`, `ragon-docs`, the Signal bridge; on a DGX Spark node also the advisor's `ragon-glm53-pair`) and the desktop app. On a client or node it also fetches the release's copy of the plugin catalogue, checks it and places it next to the install folder; if that step fails, `ragon update` says so and, when the write failed, installs nothing. On a Linux node it does not change `ragon-admin`, the Python package, so after `ragon update` there `ragon-admin --version` still shows the old release (elevated `ragon update` on a Mac or Windows node updates the node too; see [Update Ragon](updating.md)). To bring `ragon-admin` on a Linux node to the same release, run the release installer again; it installs the release's package into the node's existing Python environment:

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash -s -- --role node
```

The order of the two does not matter, and each is safe to repeat. A client has no `ragon-admin`, so `ragon update` is all it needs.

## From 0.9.11 to 0.9.12 on a Linux node {#from-0911}

- **One machine** becomes a primary by itself. The web page, sign-in and the models get one new address, `https://ragon.local`; the installer says so at the end. The old addresses still answer.
- **Several machines:** the one with the accounts becomes the primary. The others work as before for as long as you like. The installer names them at the end, on the primary. Take each one into the cluster with `ragon-admin node upgrade <name>` on the primary, once both machines have the new release. From then on that machine's model port and web search serve only itself and the primary, and a program that still uses its address gets an error that names the primary.

The installer opens the new address, which needs your password once. If it could not, everything still works at the old addresses, and `ragon-admin node door --install` opens the new one.

## Updated from 0.9.9.2: re-issue the bridge keys {#bridge-keys-from-0992}

This applies only to a Linux node updated from 0.9.9.2 that has a Signal or Telegram bridge bound to an account. The accounts service of 0.9.10.1 and later accepts a bridge's binding key only if it was minted by that version, so a key minted by 0.9.9.2 is refused: the bridge shows `webConnected` false or a 401 in its log, and your phone gets no answer. Nodes that were never on 0.9.9.2 are not affected.

The Linux node installer in [Updating a release](#updating-a-release) (`install.sh --role node`) fixes this for you. After updating `ragon-admin`, it runs `ragon-admin node user rekey-bridges`, which mints a new key for each bridge bound by 0.9.9.2, hands it to the bridge, restarts the bridge and revokes the old key. The key travels on a pipe or into a private file and never on a command line or in the output. Its output has one `re-issued the key of ...` line per bridge; a line that starts with `❌` marks a bridge that could not be handed its key, which keeps its old key and is retried on the next run. Do not use `unbind` or `bind` for this: a binding made by 0.9.9.2 is refused ("revoke key ... before unbinding or re-pairing") while its key is live, and `rekey-bridges` is the one step that replaces the key and the binding together.

To preview, or to repeat the step after a failure, run it on the node:

```bash
ragon-admin node user rekey-bridges --dry-run   # only list the bindings
ragon-admin node user rekey-bridges
```

If a line says that a bridge's unit did not start again, the new key is already in place; start it with the `sudo systemctl start <unit>` the line names. If `ragon-admin` is still the old release and has no `rekey-bridges`, rerun the Linux node installer in [Updating a release](#updating-a-release), then check the bridge connection below. A second run says that no binding holds a key from 0.9.9.2. Phones and threads are not touched.

Check each bridge that you have bound:

- Signal: `ragon signal status` shows the bridge running and connected, and a message to Note to Self gets an answer.
- Telegram: `ragon chat status` shows the bridge running, and a short question to your paired Telegram bot gets an answer.

## Install from a checkout

The steps below install from a checkout, which is what you want for changing Ragon itself.

## Prerequisites
- **A supported node machine**: the NVIDIA DGX Spark, or the Acer Veriton GN100, ASUS Ascent GX10, Dell
  Pro Max with NVIDIA Grace Blackwell, Gigabyte AI TOP ATOM, HP ZGX Nano, Lenovo ThinkStation PGX or MSI EdgeXpert.
  All have the same chip and 128 GB of unified memory, and ship DGX OS 7 (Ubuntu 24.04 underneath);
  Ragon was developed on the ASUS. A 1 TB drive is enough. The RTX Spark laptops run Windows and
  cannot be a Ragon node. Other node machines: Linux on AMD Ryzen AI Max (128 GB, [setup guide](../nodes/amd-linux.md)), Apple silicon Macs (M2 or later with 48 GB or more; by hand on M5 from 32 GB; full speed on M5; M2, M3 and M4 untested) and Windows 11 on AMD Ryzen AI Max (64 GB+).
- **Docker with the NVIDIA Container Toolkit** (on DGX Spark; plain Docker Engine on Linux on AMD). On Linux nodes the model server runs in a container. DGX OS
  ships both; on a machine reinstalled with plain Ubuntu, `ragon-admin host check` lists them,
  with bubblewrap and Avahi, among what to install. macOS and Windows nodes run `ragon-serve` natively without Docker.
- **Python 3** (Ragon is developed on 3.12) and **Git** (Linux node checkouts).
- **Disk space for model weights.** The default model's weights are tens of gigabytes, downloaded
  from Hugging Face by the first run (`ragon-admin init`) or the first `server start`.
- **Swap and an out-of-memory guard.** `ragon-admin server start` checks the host before loading a
  model and explains any setting it wants changed (swap, `sysctl` values, `earlyoom` or
  `systemd-oomd`). See [Architecture](../reference/architecture.md#keeping-the-host-alive).

## 1. Install

```bash
git clone --recurse-submodules https://github.com/dreamference/ragon.git ragon
cd ragon
python3 -m venv .venv
.venv/bin/pip install -e .
```

This installs `ragon-admin`. Put the environment on your `PATH`, for example in `~/.bashrc`:

```bash
export PATH="$HOME/ragon/.venv/bin:$PATH"
```

!!! warning "`ragon-admin`, `ragon-search` and `ragon-fetch` have to be on your PATH"
    The agent searches the web and reads pages by running `ragon-search` and `ragon-fetch`, and
    reads Gmail by running `ragon-admin gmail`, as shell commands. If they are not on the `PATH`
    the agent inherits, those commands fail and the agent concludes it has no web access.
    `ragon-admin codex build` links all three into `~/.local/bin`.

## 2. Build the terminal agent

```bash
ragon-admin codex build
```

This compiles `ragon` from the source in the repository, installs it
under `~/.local/share/dreamference/ragon/`, and links `~/.local/bin/ragon` to it. It installs a
Rust toolchain if you have none. The first build compiles several hundred dependencies and takes a
while; rebuilds after small changes take a few minutes.

## 3. First run: one command

```bash
ragon-admin init
```

It writes the config and indexes the folder you run it in, then runs the four first-run steps in
order, one progress line each (ending with how long the step took), and stops at the first that
fails, naming the command that runs that step alone:

```text
[1/4] install checks … ✅ docker, ragon and the host settings are in place (…)
[2/4] model download … ✅ the weights are in the Hugging Face cache (…)
[3/4] server start … ✅ serving qwen3.8-27b-nvfp4-dflash2 (…)
[4/4] first ragon run … ✅ ragon answered: ready (…)
```

| Step | Its own command |
|---|---|
| Install checks: docker, `ragon` and the host settings | `ragon-admin host check` (`ragon-admin host setup` applies the settings) |
| Model download: the model and its drafter | `ragon-admin model download` |
| Server start (skipped when the server already serves the model) | `ragon-admin server start` |
| A first `ragon` turn against the server | `ragon exec "Reply with the single word: ready"` |

Every step's output goes to `~/.local/state/dreamference/first-run.log`. The download is the long
part (the default model's weights are tens of gigabytes); running `init` again skips what is
already done. Check that the server is answering at any time:

```bash
ragon-admin endpoints
```

## 4. Sign in and run it

```bash
cd ~/my-project
ragon
```

To create the first account, run `ragon` in a terminal on the Linux node that keeps accounts. The "Create an account" form opens directly, and that account becomes the administrator. Once an account exists, a new computer asks you to sign in. Later starts use your saved session. [Accounts and signing in](../nodes/accounts.md) has the rest: sessions, API keys,
the node's certificate, and the primary and its secondaries.

See [Terminal agent](../terminal/overview.md) for what it can do.

## 5. Optional: the web UI and desktop app

For browser sign-in, use a node that serves accounts. On a [standalone Mac node](../nodes/mac.md#mac-node-limitations), use `ragon` in a terminal. If the Mac is paired, open the primary's web UI.

```bash
ragon web start               # Ask and Work in a browser
ragon web open                # open the page in this machine's browser, where you sign in
ragon-admin images start      # optional: image search in Ask
ragon-admin voice start       # optional: the microphone button (speech-to-text on the CPU)
```

See [Web UI](../apps/web.md).

For a window of its own:

```bash
ragon-admin desktop install     # the desktop app's packages (from npm) and its AppArmor profile (asks for sudo once)
ragon-admin desktop run
```

After that, `ragon app` also opens it. See [Desktop app](../apps/desktop/use.md).

## 6. Optional: your laptop as a client

Your other computers can use your node's model. On a Linux node, let them find it:

```bash
ragon-admin node enable          # publishes this machine to your local network (asks for sudo once)
```

!!! warning "A DGX Spark on Wi-Fi: turn power saving off"
    Clients find the node by multicast DNS, and Wi-Fi power saving, which NetworkManager turns on
    by default, loses most of it: with it on, up to ~80% of the queries to a DGX Spark went unanswered
    and laptops could not find it. `node enable` and `ragon-admin host check` warn when it is on,
    with the commands that fix it; `ragon-admin host setup` (or `sudo ragon-admin node prepare`) turns
    it off for good, with no reconnect. A Linux laptop on Wi-Fi loses the answers the same way: when
    its `ragon` finds no node and its own power saving is on, it says so, with the commands.
    On Ethernet there is nothing to do.

Then on a Linux laptop (Intel/AMD or Arm) or a Mac (Apple silicon or Intel):

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash
cd ~/my-project && ragon
```

The script installs the client: `ragon`, `ragon-search`, `ragon-fetch`, `ragon-code` (and on Linux
`ragon-docs`), plus the [desktop app](../apps/desktop/use.md) (`--no-app` leaves it
out; ships the `amd64` Linux `.deb` alongside `arm64`). On Windows 11, the same in PowerShell (a preview; Smart App Control must be off):

```powershell
irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1 | iex
```

Without `--role node` (or `-Role node`), the installers set up the client. `ragon` finds your node on the network by itself and
asks once whether to trust it, with its name and fingerprint. A cluster counts as one: its primary decides which node serves you.
If several clusters answer, you pick yours once. `ragon node list` shows what it found. On a network that blocks discovery, name
the primary yourself: `ragon login --primary <name or address>`.

On Windows, `install.ps1` installs the client into `%LOCALAPPDATA%\Programs\Ragon\bin` and
the desktop app (`-NoApp` leaves it out), puts that folder on your `Path`, and asks once for
Administrator rights: for the sandbox the agent's commands run in, the firewall rules that let
`ragon` and the app hear nodes announce themselves, and an egress audit. Over SSH there is no
desktop for that prompt; the script says so and prints the command an administrator runs instead.

A client has no `ragon-admin` (that is the Linux node's tool). To see your primary and its nodes, run `ragon node list`;
to sign in at a primary, `ragon login --primary <name or address>`; to check that the model answers, `ragon exec "say hi"`.

**ripgrep is recommended.** The agent searches your code with `rg`, and `ragon doctor` warns "search
command could not be verified" without it. Install it with `sudo apt install ripgrep` (Debian, Ubuntu),
`brew install ripgrep` (macOS) or `winget install BurntSushi.ripgrep.MSVC` (Windows).

#### Checking a release by hand {#checking-a-release-by-hand}

The installers verify every download; there is no separate key file
among the release assets. The release key is embedded in `install.sh` and `install.ps1` and kept in
the repository as `ragon-rs/release-signing.pub` (the line below is its key). To verify `SHA256SUMS.sig` yourself, download
`SHA256SUMS`, `SHA256SUMS.sig` and your system's list of programs (`ragon-<target>.sha256sums`, which `SHA256SUMS` names)
from the release, then:

```bash
echo 'release-key namespaces="ragon-release" ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAII9boVZe01adX9jSk8Hh/GAJURmqzCznictI3meZX0/i' > allowed_signers
ssh-keygen -Y verify -f allowed_signers -I release-key -n ragon-release -s SHA256SUMS.sig < SHA256SUMS
sha256sum --ignore-missing -c SHA256SUMS
sha256sum --ignore-missing -c ragon-*.sha256sums
```

To remove the client, on any of them: `ragon uninstall` (it asks first; `--purge` also removes
`~/.ragon`, your sessions and settings). The desktop app stays: remove it as any other app.

!!! note "`/airgapped` on a Mac"
    macOS's own sandbox enforces `/airgapped on`, but it is set once, when `ragon` starts: use
    `ragon airgapped default on` (or `DREAMFERENCE_RAGON_AIRGAPPED=on ragon`) and restart. Typed
    inside a running session, `/airgapped on` and `off` say so and change nothing.
