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

The NVIDIA-only parts are replaced. The container launch uses `--device /dev/kfd --device /dev/dri`
and one `--group-add` per numeric group id of `/dev/kfd` and `/dev/dri/renderD*` instead of
`--gpus all` (`gpu_docker_args` in `gpu_platform.py`). Numbers, not names: the image's group database can
give `render` another id than the host's, and a name would then not open the device. `video` and
`render` are used by name only when the device nodes cannot be read.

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

For that reason the installer does not run a node from borrowed memory. `strix_memory_facts` in
`install.sh` reads the carve-out and the RAM Linux sees (`MemTotal`) and sets a tier:

- **full**: carve-out of at least `STRIX_FULL_MIN_VRAM_GB` (48 GB) and RAM of at least
  `STRIX_FULL_MIN_RAM_GB` (24 GB).
- **entry**: at least `STRIX_ENTRY_MIN_VRAM_GB` (34 GB) and `STRIX_ENTRY_MIN_RAM_GB` (16 GB). The node
  runs fewer conversations at once.
- **none**: anything else. A carve-out below 34 GB is refused with its size and the firmware setting to
  change. A carve-out so large that Linux keeps less than 16 GB is also refused.

It prints the GTT window and the kernel's `amdgpu.*`/`ttm.*` options, but the tier does not use them.
With `--role node` a refusal stops the install. A Strix Halo with no `--role` installs the client and
says why. Keep the four constants equal to `STRIX_*` in `dreamference/hardware/gpu_platform.py`; a test
checks it.

The pre-flight refuses a start when memory stays allocated with no engine running:
`gpu_platform.py` raises `GPU memory still held by a dead process; reboot needed` when
`mem_info_vram_used` or `mem_info_gtt_used` is above `STRIX_STUCK_GPU_MEMORY_BYTES` (8 GiB) and no
`ragon-serve` is alive. A dead container's allocations are not returned until a reboot.

### Host memory at start (open)

The engine and `ragon-admin server start` both judge a start against the host's `MemAvailable`, as on
the GB10. On this platform, though, the weights, the KV page pool and the prefix KV store live in the
carve-out. On a 128 GB machine with a 64 GiB carve-out (62 GB left to Linux), the production layout
does not fit:

- ragon-serve needs its plan (46.2 GB with vision off, 48.8 GB with vision on) plus `--host-reserve-mb`
  (16,384 MiB by default).
- `ragon-admin host setup` writes the GB10's `vm.min_free_kbytes=1048576` and
  `vm.watermark_scale_factor=200`. On 62 GB these raise the Normal zone's low/high watermarks to
  about 2.2/3.5 GiB, which takes about 7 GB off `MemAvailable`: 61,256 MiB before host setup, 52,691 MiB
  after it.
- The pre-load check in `vllm_server_manager.py` adds the engine's reserve, a load peak of 0.15 x the
  weights and the side services to the plan: 68.4 GB.

After a load, measured with those checks lowered for a test, `MemAvailable` was still 54.7 GB: the
engine takes little host RAM. Until the engine and the pre-load check count the carve-out instead of
host RAM, a start on such a node is refused. `install.sh` still skips the model step on a Strix Halo,
with a message that predates the pinned `ragon-serve-hip` image.

The kernel floors (6.18.4, HWE 6.17.0-19, OEM 6.14.0-1018) are the KFD fixes for `gfx1151`. The
installer checks them before any download.

Nothing in the installer or `ragon-admin host setup` changes a firmware setting, GRUB or a kernel
parameter, and nothing reboots. Host setup only says when a newer kernel is needed. The installer
offers firmware updates (`fwupdmgr`) only at a terminal, with the default answer no; an accepted update
is staged for the next boot. Over a plain ssh with no terminal, updates are listed and nothing is
installed. The memory tuning that was measured used kernel parameters on a test machine; it is not part
of the installer.

## Release check and node gate

- `scripts/amd_linux_release_check.sh --host H --workdir DIR` is the release operator's check on each
  RC. It goes to the box over ssh, takes the GPU lock, and pulls the pinned `ragon-serve-hip` digest.
  `--no-pull` uses an image already in the box's Docker; `--image` names another one. It then runs the
  engine's ctest (at least 25 tests) and the 64-token BF16 smoke with the sparse head. The smoke's ids
  must equal `scripts/amd_linux_release_check.ids`. Last come the quick node checks. It prints one
  `AMD_LINUX_RELEASE_CHECK PASS|FAIL` line.
- `scripts/amd_linux_node_gate.sh` is the node acceptance and platform quality gate, G1 to G20. Run it
  on the node after install. `--stage full` requires all twenty checks. `--stage preview` skips the
  engine and quality checks (G4-G6, G8, G15, G19, G20) and runs the node plumbing. Live checks probe
  sysfs, KFD, the kernel floor, the carve-out, stuck GPU memory, the engine, the Avahi TXT record of
  `_ragon-node._tcp`, and the egress audit. Multi-machine and long checks read `G<n>.env` files with
  `key=value` lines from `--evidence DIR`. `--dry-run` lists what would run.

## Tests

The `install.sh` memory and kernel reads take their inputs from `RAGON_DRM_DIR`, `RAGON_MEMINFO` and
`RAGON_CMDLINE`, so the tests run on any machine with fixture directories.

## Related

- [Install modes](install-modes.md#the-strix-halo-linux-node)
- [Models and engines](models-and-engines.md)
