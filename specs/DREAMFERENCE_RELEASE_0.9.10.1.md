# Ragon 0.9.10.1 — release notes

Release notes for version 0.9.10.1, a release on main one day after 0.9.10: the Windows node and the Apple silicon Mac node, which 0.9.10 announced for this release, with the engines of 0.9.10 unchanged (`ragon-serve` `7014eb5d`; the Mac engine tarball `7aaf08cd`, the Windows engine files as pinned for 0.9.10). The node gate rows of both platforms and their rulings are in the release job's report; the description between the two rules is the GitHub release text.

---

## Ragon 0.9.10.1

**Ragon 0.9.10.1 adds two nodes: a Windows 11 PC with AMD Ryzen AI Max, and an Apple silicon Mac (M5 Max, M5 Pro).** Both serve the same model as the other nodes, and the clients on your network find them by themselves. The engines are the ones of 0.9.10, unchanged.

### What you get

- **Windows node:** `install.ps1 -Role node` installs the node as a Windows service that starts with the PC, with nobody signed in. Clients find it on a private network, pair with it, run jobs on it and hand it Night Shift tasks; a DGX Spark node can copy its model to it (`sync-model`, resumed by hash after a break). The service stops the engine when the PC runs short of memory and restarts it when memory is back.
- **Apple silicon Mac node:** `install.sh --role node` on macOS 27.2 or later installs the node as a system service that starts with the Mac, with nobody logged in, and serves the model to your local network on port 8000.
- **Pairing and Night Shift from every client:** Linux, macOS and Windows clients pair with a node and hand it Night Shift tasks with `ragon` alone, without `ragon-admin`.

### Before and after you update

1. **Updating:** update a client or a Windows node with `ragon update`, or re-run the release installer (`install.sh`, `install.ps1`).
2. **Mac node:** update it by running `install.sh --role node` again; `ragon update` on the Mac updates your own client only.
3. **Windows node after a power cut:** some PCs stay off when power comes back. Turn on "restore on AC power loss" (or the same setting under another name) in the PC's firmware, or press the power button once; the node service then starts by itself, with nobody signed in.

### Security

- **Fixed: a client on the network could pass the first-account check.** The model gate and the accounts service read request headers differently, so a request from the network could pass as local. 0.9.10 has this flaw: update every node and client.

### Known issues

- **Windows node without web search, voice, image search and the forge:** the node serves the model, jobs and Night Shift; these four come in 0.9.11. A client's own web search keeps working.
- **Windows node, checked in 0.9.11:** the network audit (`ragon-admin audit egress`), image input and structured output, and its memory figures beyond idle. A long Work turn there took 191 s; a time limit set for the node comes in 0.9.11.
- **Mac node: model serving only.** It runs no jobs, takes no pairing, model copy or Night Shift tasks, and has no phone messengers, web search, voice, image search, forge or network audit yet; these come in 0.9.11, with its memory figures. Use it on a trusted network only: like 0.9.10's Mac engine, it does not check a sign-in or an API key on port 8000.
- **Windows idle memory (W2)** from 0.9.10 is unchanged: an idle engine at 32K context holds 1.1 to 1.5 GiB more than the target.

---
