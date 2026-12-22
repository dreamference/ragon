# Troubleshooting

Start with what failed: the install, finding the node, the model, or the agent itself.

## The install stopped

The installer changes nothing until its checks pass, and every refusal ends with "Nothing was installed". Read the last line, then find it here.

| What it says | What to do |
| --- | --- |
| "this machine cannot be a Ragon node" | The machine is below the 64 GB entry tier or has no supported chip. Install the client with `--role client` and use a node on your network. See [System requirements](../get-started/system-requirements.md). |
| "free at least N GB and run this again" | The default model needs more free disk than the machine has. Free the space, or pass `--no-model` to install the node without the model. |
| "release … is not signed" or "failed its signature check" | The installer verifies an Ed25519 signature on the release's checksums and refuses anything unsigned. Do not work around it; download again, and see [Checking a release by hand](../get-started/installation.md#checking-a-release-by-hand). |
| "sudo did not accept the password" or "needs root, sudo wants a password, and there is no terminal" | A node install changes the machine as root. Run the command in a terminal where you can type your password. |
| "unsupported processor" or "this script installs on Linux and macOS" | On Windows use `install.ps1`; other processors are not supported. |
| "this Strix Halo cannot be a Ragon node" | The AMD machine failed a node check (kernel, firmware memory setting). Follow [Linux on AMD Ryzen AI Max](../nodes/amd-linux.md#troubleshooting), or install the client. |

`install.sh --dry-run --role node` on a Mac shows what a node install would check and change, without changing anything. To check a machine before installing, run the [fit check](../get-started/will-it-run.md).

## `ragon` cannot reach a model

On the client:

```bash
ragon node list              # the nodes it found, and which one it uses
ragon exec "say hi"          # does the model answer?
```

On the node:

```bash
ragon-admin host check       # host settings, Wi-Fi power saving, missing packages
ragon-admin status           # what is running
ragon-admin server start     # load the model (several minutes the first time)
```

- The node is not found on Wi-Fi: power saving drops most of the network answers; `ragon-admin host check` warns about it.
- The node starts and exits at once on a 32 GiB machine: it needs 64 GB or more. Use that machine as a client.
- More about the node: [Troubleshooting nodes](../nodes/troubleshooting.md), [Models](../models/overview.md#troubleshooting).

## Other problems

- Night Shift: [Manage Night Shift](../night-shift/manage.md#troubleshooting).
- Reaching a DGX Spark from elsewhere: [Away from home](../nodes/remote.md#what-if-it-does-not-work).
- The node's own checks: [Node monitoring](../nodes/monitoring.md#where-to-look-when-a-check-is-not-ok).
- Something the egress audit flagged, or a bug: the [FAQ](../community/faq.md) and [Feedback and help](../community/feedback.md).

## Debug logs

Set `RUST_LOG` (for example `RUST_LOG=codex_mcp=trace ragon`). The
interactive interface writes its log to `~/.ragon/logs_2.sqlite`, which
`ragon-admin logs mcp` reads.
