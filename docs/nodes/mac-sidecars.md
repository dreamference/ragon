# macOS node sidecars

Web search, image search and speech-to-text run on a Mac node next to the model. The Mac node installer sets them up; see [Apple silicon Mac](mac.md) to install one.

**Planned** A private Git server on a Mac node. It is not shipped yet.

The services and ports are on [Sidecars on every node](sidecars.md).

## How they run

Every service runs natively: no Docker Desktop, no virtual machine and no reboot. Each is a system service with a memory limit and a restart rule, and `ragon-admin node status` lists them. Speech-to-text and image search use the CPU, so they take no GPU memory from the model.

If macOS asks you to allow one of them on your local network, the installer tells you where. You do this once.
