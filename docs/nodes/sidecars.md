# Sidecars on every node

A node also provides search, image search, voice input and a private Git server, next to the model, and every client uses them the same way.

<p>DGX Spark and Linux AMD nodes have all four. A macOS node has web search, image search and speech-to-text. <strong>Planned</strong>: the private Git server on macOS, and all four on Windows; they are not shipped there yet.</p>

A node runs these four services, called sidecars, next to the model server. A client cannot tell which platform answers: the ports on loopback, the paths and the JSON are the same everywhere.

| Sidecar | Answers | Port |
| --- | --- | --- |
| Web search | `ragon-search` | 8888 |
| Image search | the `image_search` tool and the app's image search | 8768 |
| Speech-to-text | the microphone in the app and in `ragon web` (`/api/transcribe`) | behind the web server |
| Forge | pushes over SSH and `/forge/` through `ragon web` | the forge's own ports |

## Where each sidecar runs

| | DGX Spark | Linux AMD | Windows | macOS |
| --- | --- | --- | --- | --- |
| Web search | container | container | native | native |
| Image search | container | container | native | native, on the CPU |
| Speech-to-text | container, CPU | container, CPU | native, CPU | native, CPU |
| Forge | container | container | native | native |
| Memory bound | container limits | container limits | service limits | service limits |

DGX Spark and Linux AMD nodes already work this way, and so do the first three on macOS.

## What holds on every platform

- A node that is one half of an [advisor](../terminal/advisor.md) pair runs none of them until the advisor is removed.
- Every sidecar listens on loopback only, with two exceptions: the forge, and web search on an advertised DGX Spark or Linux node, which answers your local network unless the node waits for a primary or belongs to a cluster ([who reaches what](../reference/privacy.md#network-exposure)). The forge's SSH and web ports follow the node's other firewall rules. On a node that accepts only its primary, a forge that is a read-only mirror listens on loopback too.
- Each sidecar has a memory cap. The caps are subtracted from the engine's budget at `server start`.
- A failed sidecar does not take the node out. The feature that needs it answers "not available on this node" with the reason, and `ragon server status` lists each sidecar's state.
- The image and speech models download on first use, after the same consent question as other downloads.
- After a reboot with nobody signed in, every sidecar comes back within the node's health limit.
- `/airgapped on` stops the web-search sidecar's outbound queries and refuses `ragon-search` with the same sentence as on Linux. The egress audit covers every sidecar process.

## Not hosted on Windows or macOS nodes

The messenger bridges, the Google service, the remote-access control plane and the fleet hub stay off these nodes. No sidecar uses the GPU.

## Setup

There is nothing extra to install and no reboot on either platform.

See [Windows sidecars](windows-sidecars.md) and [macOS sidecars](mac-sidecars.md).
