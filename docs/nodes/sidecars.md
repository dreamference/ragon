# Sidecars on every node

<p><strong>Planned</strong> Sidecars and the forge on Windows and macOS nodes are not shipped yet. This page describes the design and is not a statement of what those nodes do today.</p>

A node runs four sidecars next to the model server. A client cannot tell which platform answers: the ports on loopback, the paths and the JSON are the same everywhere.

| Sidecar | Answers | Port |
| --- | --- | --- |
| Web search | `ragon-search` | 8888 |
| Image search | the `image_search` tool and the app's image search | 8768 |
| Speech-to-text | the microphone in the app and in `ragon web` (`/api/transcribe`) | behind the web server |
| Forge | pushes over SSH and `/forge/` through `ragon web` | the forge's own ports |

## Where each sidecar runs

| | DGX Spark | Linux AMD | Windows | macOS |
| --- | --- | --- | --- | --- |
| Web search | container | container | Ragon WSL2 distribution | native, Ragon's packed Python |
| Image search | container | container | Ragon WSL2 distribution | native, ONNX on the CPU |
| Speech-to-text | container, CPU | container, CPU | WSL2 distribution, CPU | native, CPU |
| Forge | container | container | Ragon WSL2 distribution | native, the project's build |
| Memory bound | container caps | container caps | `.wslconfig` and container caps | launchd limits |

DGX Spark and Linux AMD nodes do not change.

## What holds on every platform

- Every sidecar listens on loopback only, with one exception: an advertised DGX Spark or Linux node publishes web search to your local network. The forge's SSH and web ports follow the node's other firewall rules.
- Each sidecar has a memory cap. The caps are subtracted from the engine's budget at `server start`.
- A failed sidecar does not take the node out. The feature that needs it answers "not available on this node" with the reason, and `ragon server status` lists each sidecar's state.
- The image embedder and the speech model download on first use, after the same consent prompt as other downloads.
- After a reboot with nobody signed in, every sidecar comes back within the node's health limit.
- `/airgapped on` stops the web-search sidecar's outbound queries and refuses `ragon-search` with the same sentence as on Linux. The egress audit covers every sidecar process.

## Not hosted on Windows or macOS nodes

The messenger bridges, the Google service, the remote-access control plane and the fleet hub stay off these nodes. No sidecar uses the GPU.

## The one reboot (Windows)

Enabling WSL needs one reboot. The installer tells you so, never reboots without being asked, and carries on when you run it a second time. macOS needs no reboot.

See [Windows sidecars](windows-sidecars.md) and [macOS sidecars](mac-sidecars.md).
