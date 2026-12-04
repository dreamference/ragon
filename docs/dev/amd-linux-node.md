# Linux node on Strix Halo (gfx1151)

Developer notes for the Linux-on-AMD node platform in 0.9.10. The user-facing setup is in
[Linux on AMD Ryzen AI Max](../nodes/amd-linux.md). This page says what runs where, which files
hold the platform rules, and why the memory path is what it is.

The platform id is `strix-halo-linux`. `dreamference/hardware/gpu_platform.py` names it, and
`DREAMFERENCE_PLATFORM` overrides the detection. The GB10 platform (`gb10`) is the other one.

## What is shared with the GB10 node

Most of the node is the same Linux code as the GB10 node:

- The Python node services, the `ragon-admin` commands and the `install.sh` flow.
- systemd user units with lingering, the Docker-run model server, the sidecars, Forgejo, and the bridges.
- Host safety: the PSI memory watchdog, swap, the sysctls and `earlyoom`. These come from
  `vllm_server/host_safety_setup.py` and `check_host_safety()`.

The NVIDIA-only parts are replaced. The container launch uses `--device /dev/kfd --device /dev/dri`,
`--group-add video` and `--group-add render` instead of `--gpus all`.

## Where the model server runs

The engine has no host build for this platform. It runs in `ghcr.io/dreamference/ragon-serve-hip`, an
`linux/amd64` image with the TheRock runtime inside. The image is pinned by digest in the model matrix registry
(`hardware/model_matrix_registry.py`); `scripts/pin_ragon_serve_image.py --platform strix-halo-linux`
moves only that digest. Nothing on the host needs ROCm, so the host needs only the kernel driver, the
firmware and Docker.

## The memory path

The GPU's memory has two parts on this chip:

- **Reserved memory.** The firmware carve-out, read from `mem_info_vram_total`. The engine's
  `hipMalloc` lands here. This is the path the node uses.
- **Borrowed memory.** System RAM the GPU reads through its page tables. Pinned host memory and managed
  memory can take it. Borrowed memory works, up to the kernel's system-memory cap, but it is significantly slower than the
  reserved path for prefill and model load.

For that reason the installer does not run a node from borrowed memory. It reads the carve-out and the GTT
window (`install.sh`, `strix_memory_facts`), and refuses a node whose total usable memory is below
`STRIX_MIN_USABLE_GIB` (43). It warns below `STRIX_WARN_USABLE_GIB` (86), where fewer than four sessions
fit. Keep the two constants equal to `STRIX_HALO_*` in `dreamference/hardware/hardware_manager.py`.

The pre-flight refuses a start when memory stays allocated with no engine running:
`gpu_platform.py` raises `GPU memory still held by a dead process; reboot needed` when
`mem_info_vram_used` or `mem_info_gtt_used` is above `STRIX_STUCK_GPU_MEMORY_BYTES` (8 GiB) and no
`ragon-serve` is alive. A dead container's allocations are not returned until a reboot.

The kernel floors (6.18.4, HWE 6.17.0-19, OEM 6.14.0-1018) are the KFD fixes for `gfx1151`. The
installer checks them before any download.

Nothing in the installer changes the firmware, GRUB or kernel parameters, and nothing reboots. The
memory tuning that was measured used kernel parameters on a test machine; it is not part of the
installer.

## Release check and node gate

- `scripts/amd_linux_release_check.sh` runs the Linux-AMD release checks on a built release. Its file
  list is `scripts/amd_linux_release_check.ids`.
- `scripts/amd_linux_node_gate.sh` is the node gate for a box that will serve. It is planned to read the
  engine's "free before page pool" line at first start and compare it with the installer's estimate. It has
  not landed on the main branch yet.

## Tests

The `install.sh` memory and kernel reads take their inputs from `RAGON_DRM_DIR`, `RAGON_MEMINFO` and
`RAGON_CMDLINE`, so the tests run on any machine with fixture directories.

## Related

- [Install modes](install-modes.md#the-strix-halo-linux-node)
- [Models and engines](models-and-engines.md)
