# macOS node sidecars

**Planned** Search, image search, voice input and a private Git server on a Mac node, next to the model. These are not shipped yet; see [Apple silicon Mac](mac.md) for what a Mac node does today.

The services and ports are on [Sidecars on every node](sidecars.md).

## The plan

Every service runs natively: no Docker Desktop, no virtual machine and no reboot. Each is a system service with a memory limit and a restart rule, and `ragon server status` lists them. Speech-to-text and image search use the CPU, so they take no GPU memory from the model.

If macOS asks you to allow one of them on your local network, the installer tells you where. You do this once.
