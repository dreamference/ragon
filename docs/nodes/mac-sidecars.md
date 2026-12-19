# macOS node sidecars

<p><strong>Planned for 0.9.11</strong> This page describes the design. macOS node sidecars are not part of 0.9.10; see [Apple silicon Mac](mac.md) for what 0.9.10 does.</p>

On macOS every sidecar runs natively. There is no Docker Desktop and no Linux virtual machine, and no reboot is needed.

| Sidecar | How it runs |
| --- | --- |
| Web search | a pinned SearXNG release in the Python runtime packed with Ragon, not the system's |
| Image search | the embedder through ONNX Runtime on the CPU |
| Speech-to-text | the speech model on the CPU, so it takes no GPU time or memory from the engine |
| Forge | the project's own signed build of Forgejo with SQLite, its data under the node's data folder |

Each sidecar is a LaunchDaemon of the node's role account, with a memory limit and a restart rule. `ragon node status` reads their state from launchd.

## Local Network approval

If macOS asks to approve a daemon that talks on your network (the forge's SSH port, its mDNS service), the installer tells you where to grant it. You do this once.

The table of sidecars is on [Sidecars on every node](sidecars.md).
