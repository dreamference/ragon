# Sidecars and the forge on Windows and macOS nodes

**Status:** proposed 2026-12-07 for 0.9.11; nothing built. The owner moved sidecars on Windows and Mac nodes from 1.0 into 0.9.11 on 2026-12-07. The owner's answers of 2026-12-07 are folded in; no open point is left, and the coordinator defaults the owner may veto are labelled as such.
**Builds on:** [DREAMFERENCE_WINDOWS_NODE](./DREAMFERENCE_WINDOWS_NODE.md) §4.3 (the routes compared), [DREAMFERENCE_MAC_NODE](./DREAMFERENCE_MAC_NODE.md) §4.5 and §4.7 (the supervisor's memory cap, the native routes), [DREAMFERENCE_RAGON_WINDOWS_ARM](./DREAMFERENCE_RAGON_WINDOWS_ARM.md) §8.3 and §9 (the distribution's costs, host safety on Windows), [DREAMFERENCE_RAGON_FORGEJO](./DREAMFERENCE_RAGON_FORGEJO.md), [DREAMFERENCE_RAGON_RTX_NODES](./DREAMFERENCE_RAGON_RTX_NODES.md), `docs/dev/windows-engine-phase1.md` (the owner's 2026-11-10 constraints), `docs/dev/cli.md` (the sidecars behind `ragon web` and the app).

---

## 0. Decisions

| # | Decision | Source |
|---|---|---|
| S0.1 | **Sidecars and the forge on Windows and Mac nodes ship in 0.9.11** (they were "1.0" on 2026-11-28). | Owner, 2026-12-07 |
| S0.2 | **Windows: the sidecars and the forge run in a Ragon WSL2 distribution; the engine stays native.** This replaced WN2's "native per sidecar" (2026-11-06). **Withdrawn 2026-12-15: every part of a Windows node is a native Windows program, no WSL.** | Owner Q117, 2026-11-10; owner ruling, 2026-12-15 |
| S0.3 | **macOS: native per sidecar** (no Docker Desktop, no Linux VM), owned by the node's role account. | Owner MN2 (b), 2026-11-20 |
| S0.4 | **Docker Desktop is never required.** Inside the WSL2 distribution Ragon runs Docker Engine, which has no subscription condition. | WINDOWS_NODE §4.3 |
| S0.5 | **Not hosted on Windows or Mac nodes in 0.9.11:** the messenger bridges (they run on the primary only), the Google service, the remote-access control plane, the fleet hub. The public web page's outbound tunnel and its loopback listener are not in this list: every node platform serves the public page (owner answer Q113 of 2026-12-07; PUBLIC_WEB PW-65 and PW-66). On Windows it comes with 0.9.12 (PW-65). | WINDOWS_NODE §1.2, MAC_NODE §1.2, the bridges-on-primary spec |
| S0.6 | If a feature is late the date moves, the scope stays. | Owner Q3, 2026-12-07 |

---

## 1. Scope

The sidecars a Linux node runs today, and what each answers:

| Sidecar | Linux node today | Port (loopback) | Answers |
|---|---|---|---|
| Web search | SearXNG container | 8888 | `ragon-search` |
| Image search | the image-search service plus a SigLIP embedder on the CPU | 8768 | the `image_search` tool, the app's image search |
| Speech-to-text | a CPU speech container | behind `/api/transcribe` | the app's and `ragon web`'s microphone |
| Forge | Forgejo, rootless container, 1 GiB cap, its own mDNS service | the forge's ports | pushes over SSH, `/forge/` through `ragon web` |

owner answer Q61 of 2026-12-07: all four on Windows and Mac nodes in 0.9.11.

### 1.1 Requirements common to every platform

- **C1. Same interface.** A client cannot tell which platform answers: the same ports on loopback, the same paths, the same JSON. The existing client tests of each sidecar run unchanged against each platform's sidecar (a conformance suite of recorded requests and the expected answers' shape).
- **C2. Loopback only.** Every sidecar listens on 127.0.0.1 (the forge's SSH and web ports as on Linux, through the same firewall rules as the node's other ports: Private and Domain profiles only on Windows; the application firewall entry on macOS). A test scans the listening sockets after start and fails on any other address.
- **C3. Bounded memory.** Each sidecar has a memory cap; the sum is subtracted from the engine's budget at `server start` (coordinator default, owner may veto, question Q66). The caps are written in the model registry's platform entry, not in code.
- **C4. A failed sidecar does not take the node out.** The node stays ready; the feature that needs the sidecar answers "not available on this node" with the reason (owner answer Q67 of 2026-12-07). `ragon node status` lists each sidecar's state.
- **C5. Models on first use.** The image embedder and the speech model download on first use, with the same consent prompt desk work uses (owner answer Q68 of 2026-12-07); `ragon model pull --sidecars` fetches them ahead for air-gapped installs.
- **C6. Unattended.** After a reboot with nobody signed in, every sidecar comes back within the node's health limit.
- **C7. The egress audit** covers every sidecar process on each platform (the metasearch sidecar's outbound queries are its declared exception, as on Linux; nothing else leaves).
- **C8. `/airgapped on`** stops the web-search sidecar's outbound queries exactly as on Linux and refuses `ragon-search` with the same sentence.

---

## 2. Windows: the Ragon WSL2 distribution

**Dropped (owner ruling, 2026-12-15): Windows node sidecars are native only, no WSL.** The installer's WSL part, the distribution's build and the supervisor's rule for it are removed; SC1 to SC5 and the WSL half of SC14 are not built. `install.ps1 -Role node` with `RAGON_ENABLE_WSL=1` set refuses before it changes anything and names the way that works: the same command without the variable. Ragon never reads or changes a WSL distribution or a `.wslconfig` a user has. W1 to W8 and the "WSL2" cells of section 4 stay below only as the record of the design that was compared.

### 2.1 Design

- **W1.** One WSL2 distribution named `Ragon`, imported by `install.ps1 -Role node` from a tarball the release ships (Ubuntu 24.04 base; x64 for x64 nodes, arm64 for the Arm laptop). Docker Engine inside, the same container images as Linux nodes, and `ragon-admin images`, `voice` and `forge` with their timers running unchanged inside.
- **W2.** `.wslconfig` caps the distribution's memory at the sum of C3's caps plus the distribution's own need; `networkingMode = mirrored` so the containers' loopback ports are the host's loopback ports.
- **W3.** Enabling WSL needs one reboot; the installer says so, never reboots unasked, and resumes on its second run (WINDOWS_NODE §6 step 6).
- **W4.** The `RagonNode` service starts the distribution at boot under the node's service account and stops it with the node. **[?] The first row is a probe:** does a WSL2 distribution start and keep running at boot with nobody signed in, under a non-administrator service account? If not, the fallback is a scheduled task at startup under the same account; if neither works, the item reports BLOCKED with the probe's evidence and the owner decides.
- **W5.** Host safety: the distribution's memory sits outside the engine's Job Object; the supervisor reads it (the VM's committed memory) with the other budgets and stops the distribution before the engine when memory runs short (WINDOWS_ARM §9's order: the least important first).
- **W6.** Speech-to-text on the CPU inside the distribution on AMD and RTX nodes (owner answer Q64 of 2026-12-07); nothing in the distribution uses the GPU.
- **W7.** `/airgapped on`: the sandboxed commands of `ragon` cannot reach `wsl.exe` or Docker's pipe (WINDOWS_NODE G17).
- **W8.** `ragon update` updates the distribution's images by digest and the distribution itself by tarball when its base changes; a failure rolls back to the previous tarball.

### 2.2 Costs, stated

About 3 to 5 GB for the distribution and about 15 GB of images **[E]** (WINDOWS_ARM §8.3); one reboot at install; a second memory layer that W2 and W5 bound.

---

## 3. macOS: native per sidecar

| Sidecar | Native route | Default |
|---|---|---|
| Web search | A pinned SearXNG release in its own Python runtime packed with Ragon (the same packed runtime desk work ships), run by the role account | coordinator default, owner may veto, question Q62 |
| Image search | The SigLIP embedder through ONNX Runtime on the CPU, behind the same service interface | – |
| Speech-to-text | The same speech model on the CPU, so it never takes GPU time or memory from the engine (MAC_NODE §4.7) | owner answer Q63 of 2026-12-07 |
| Forge | The pinned Forgejo release built by the project for macOS on Apple silicon with SQLite, run as a LaunchDaemon of the role account; its data under the node's data folder | owner answer Q65 of 2026-12-07 |

- **M1.** Each sidecar is a LaunchDaemon of the node's role account (`_ragon`, MN4), with a memory limit and a restart rule; `ragon node status` reads their state from launchd.
- **M2.** The forge build is reproducible from the pinned tag in the project's CI, signed and notarized with the node's other binaries (MAC_NODE MN7), and upstream's test suite runs on macOS in that CI job.
- **M3.** Local Network privacy: if macOS asks for approval for a daemon that talks on the LAN (the forge's SSH port, the mDNS service), the installer says where to grant it, once (MAC_NODE MN10).
- **M4.** The packed Python runtime is the one desk work ships (`ragon-rs/desk-env`), not the system's; a test checks the SearXNG daemon's interpreter path.

---

## 4. Platform table

| | DGX Spark | Linux AMD | Windows AMD | Windows RTX | macOS |
|---|---|---|---|---|---|
| Web search | container (today) | container (today) | WSL2 distribution | WSL2 distribution | native, packed Python |
| Image search | container | container | WSL2 distribution | WSL2 distribution | native, ONNX on CPU |
| Speech-to-text | container, CPU | container, CPU | WSL2, CPU | WSL2, CPU (Q64) | native, CPU (Q63) |
| Forge | container | container | WSL2 distribution | WSL2 distribution | native, the project's build (Q65) |
| Memory bound | the container caps | the container caps | `.wslconfig` + per-container caps | same | launchd limits |
| New in 0.9.11 | nothing | nothing | all | all | all |
| Gate box in the fleet | yes | yes | yes | no (RTX_NODES §10) | yes |

DGX Spark and Linux AMD do not change: a test checks that the Linux sidecar launch arguments are byte-identical before and after.

---

## 5. Out of scope for 0.9.11

- The Google service, the bridges, the remote-access control plane and the fleet hub on Windows or Mac nodes (S0.5).
- GPU use by any sidecar (owner answers Q63 and Q64 of 2026-12-07).
- Image generation.
- A sidecar on a client that is not a node (clients use their node's sidecars, as today).

---

## 6. The gate

On each of Windows AMD, Windows RTX and macOS, on a fresh node install, in one run:

| # | Check | Pass |
|---|---|---|
| SG1 | Reboot with nobody signed in | every sidecar healthy within the node's limit (C6) |
| SG2 | `ragon-search` from a client | results; `/airgapped on` refuses with the Linux sentence (C8) |
| SG3 | Image search from the app | results for the conformance queries |
| SG4 | `/api/transcribe` from the app | the conformance clip transcribed |
| SG5 | Forge: push over SSH, `/forge/` through `ragon web`, the forge's mDNS service seen, the backup runs | as WINDOWS_NODE G13 |
| SG6 | Listening sockets | loopback only, except the forge's declared ports (C2) |
| SG7 | Memory | a sidecar past its cap is stopped, the engine keeps serving; a node-wide shortage stops sidecars before the engine (W5, M1) |
| SG8 | A sidecar broken on purpose | the node stays ready; the feature says "not available on this node" (C4) |
| SG9 | Egress audit with every sidecar running | exit 0 (C7) |
| SG10 | Update and rollback | images, distribution or daemons updated; a forced failure rolls back (W8, M2) |

---

## 7. Rows

Sizes are agent-days **[E]**. Box classes: *none*, *Windows AMD box*, *Windows RTX gate box* (not enrolled, RTX_NODES §10), *Mac gate box*, *Mac build box*, *Linux build host*. Model class: *strongest* for security rows, *mid* for the rest, *cheapest* for docs.

| Row | What | Depends on | Size | Box | Model |
|---|---|---|---|---|---|
| SC1 | Probe W4: WSL2 at boot under the service account, no one signed in; the fallback; the evidence | – | 1 | Windows AMD box | mid |
| SC2 | The distribution tarball (x64 and arm64) built in CI from a pinned base, with Docker Engine and the sidecar images by digest | SC1 | 2 | Linux build host | mid |
| SC3 | `install.ps1 -Role node`: enable WSL (one reboot, resume), import the distribution, `.wslconfig` (W1 to W3), a `-WhatIf` dry run | SC2 | 2 | Windows AMD box | mid |
| SC4 | The supervisor's lifecycle and memory rule for the distribution (W4, W5), `ragon node status` lines | SC3 | 2 | Windows AMD box | mid |
| SC5 | `/airgapped on` on a Windows node with the distribution running (W7) and the egress audit (C7) | SC4 | 1.5 | Windows AMD box | strongest |
| SC6 | macOS web search: SearXNG in the packed runtime as a LaunchDaemon (M1, M4) | DESK_WORK P1.1 (the packed Python runtime) | 2 | Mac build box | mid |
| SC7 | macOS image search: ONNX embedder on the CPU | – | 2 | Mac build box | mid |
| SC8 | macOS speech-to-text on the CPU | – | 1.5 | Mac build box | mid |
| SC9 | macOS forge: the project's build in CI, signed, upstream's tests on macOS, LaunchDaemon, backup (M2) | – | 3 | Mac build box | mid |
| SC10 | macOS Local Network approval and firewall entries (M3, C2) | SC6 | 1 | Mac gate box | mid |
| SC11 | The conformance suite of C1 and the platform-independence tests (C2, C3, C4, C5) | – | 2 | none | mid |
| SC12 | Security review of the distribution and the daemons: accounts, listening sockets, update path | SC5, SC10 | 1 | none | strongest |
| SC13 | The gate SG1 to SG10 on Windows AMD and macOS | all above | 1 + 1 night | Windows AMD box, Mac gate box | mid |
| SC14 | The gate on Windows RTX: the x64 tarball on the RTX 5090 box and the arm64 tarball on the Arm laptop, each with the W4 boot probe repeated there | SC13, the RTX boxes | 1.5 | Windows RTX gate box, Arm laptop | mid |
| SC15 | Docs: node pages for Windows and macOS, the sidecar table, the one reboot | SC13 | 1 | none | cheapest |

About 24.5 agent-days, summed from the rows, plus one gate night **[E]**. Windows (SC1 to SC5) and macOS (SC6 to SC10) run in parallel.

### 7.1 Acceptance per row

| Row | Accepted when |
|---|---|
| SC1 | A written yes or no with the commands and their output; on no, the fallback tried and its result |
| SC2 | The tarballs build in CI from a clean runner; image digests recorded; a second build is byte-identical |
| SC3 | Dry run prints every step and changes nothing; a fresh install reaches a running distribution after one reboot |
| SC4 | SG1 and SG7 pass on the Windows AMD box |
| SC5 | SG9 passes; the sandbox cannot reach `wsl.exe` or Docker's pipe at `/airgapped on` |
| SC6 to SC9 | Each sidecar's C1 conformance cases pass on the Mac build box |
| SC10 | SG5's mDNS and SSH checks pass on the gate box after the approval step |
| SC11 | The suite runs against Linux, and is wired to run against each new platform |
| SC12 | Findings fixed or ruled out in writing |
| SC13 | SG1 to SG10 pass in one run with a report |
| SC14 | SG1 to SG10 pass in one run on each RTX box with a report, and the W4 probe's yes or no is written for each |
| SC15 | The docs build; no host name, address or person in the text |

---

## 8. Open points (each with its default)

| Question | Default |
|---|---|
| Q61 which sidecars | ANSWERED: All four |
| Q62 macOS search runtime | Coordinator default (owner may veto): The packed runtime shipped with Ragon |
| Q63 speech on Mac | ANSWERED: CPU |
| Q64 speech on Windows | ANSWERED: CPU, in the distribution |
| Q65 forge on macOS | ANSWERED: The project's build of the pinned release |
| Q66 memory | Coordinator default (owner may veto): A fixed cap per sidecar, taken from the engine's budget |
| Q67 a failed sidecar | ANSWERED: The node stays ready |
| Q68 sidecar models | ANSWERED: Downloaded on first use, with consent |
