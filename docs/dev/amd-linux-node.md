# Linux node on Strix Halo (gfx1151)

Developer notes for the Linux-on-AMD node platform. The user-facing setup is in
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
moves that digest, the engine commit it stands for and whether that engine takes `--telemetry`. An image may
list `telemetry` only after tracker #1800, because until then the telemetry writer refuses the spans of an engine
that runs as root in its container. Nothing on the host needs ROCm, so the host needs only the kernel driver, the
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

- **full**: carve-out of at least `STRIX_MIN_VRAM_GB` (60 GB) and RAM of at least
  `STRIX_FULL_MIN_RAM_GB` (24 GB).
- **entry**: the same carve-out and `STRIX_ENTRY_MIN_RAM_GB` (16 GB). The node runs fewer
  conversations at once.
- **none**: anything else. A carve-out below 60 GB is refused with its size and the firmware setting to
  change. A carve-out so large that Linux keeps less than 16 GB is also refused.

It prints the GTT window and the kernel's `amdgpu.*`/`ttm.*` options, but the tier does not use them.
With `--role node` a refusal stops the install. A Strix Halo with no `--role` installs the client and
says why. The 60 GB is the least for which
`strix_paged_plan` gives one 32,768-token session (59.1 GB), so a machine called a node can start its
model. The engine has its own rule beside it: 12 GiB of the carve-out stay free. A 64 GB machine cannot
reserve 60 GB and is client only. Keep the three constants equal to `STRIX_*` in `dreamference/hardware/gpu_platform.py`; a test
checks it.

The pre-flight refuses a start when memory stays allocated with no engine running:
`gpu_platform.py` raises `GPU memory still held by a dead process; reboot needed` when
`mem_info_vram_used` or `mem_info_gtt_used` is above `STRIX_STUCK_GPU_MEMORY_BYTES` (8 GiB) and no
`ragon-serve` is alive. A dead container's allocations are not returned until a reboot.

### Host memory at start

The plan is counted against the memory it is allocated from, and the reserve against host memory:

- The weights, the KV page pool, the prefix KV store and the workspace live in the carve-out. On a
  128 GB machine with a 64 GiB carve-out, `hipMemGetInfo` reports 68,719,476,736 bytes total, while
  Linux sees about 62 GB (`MemTotal`). ragon-serve checks its plan (46.2 GB with the production layout)
  against the carve-out's free memory, and keeps `--host-reserve-mb` (16,384 MiB by default) free in
  host memory. Its `--plan-only` line says `"host_planned_bytes":0` there.
- The pre-load check in `vllm_server_manager.py` counts `host_planned_bytes` (when the engine reports
  it) rather than the whole plan, plus the engine's reserve, the load peak and the side services, against
  `MemAvailable`. When the field is missing, as on the GB10, it counts the whole plan, as before.
- `ragon-admin host setup` sizes `vm.min_free_kbytes` to 1 % of host RAM, at most the GB10's
  1,048,576 kB: 654,669 kB on 62 GB. With the GB10's value, the watermarks took about 7 GB off
  `MemAvailable` (61,256 MiB before host setup, 52,691 MiB after it).

Measured on a 128 GB machine: loading 32.3 GB of weights and 1.3 GB of scratch into the carve-out
lowered `MemAvailable` by at most 0.6 GB, and only for a moment. The HIP build has no vision tower, so
on `strix-halo-linux` the launcher starts the model text-only (`--vision off`).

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
  must equal `scripts/amd_linux_release_check.ids`. With `--install-from` it also installs the RC and
  starts its server, which must list the model and answer one question correctly. It does so only on
  a box that holds nothing of a node (containers, user services, ports, advertisement); otherwise it
  refuses first and names what to remove. Last come the quick node checks. It prints one
  `AMD_LINUX_RELEASE_CHECK PASS|FAIL` line.
  For a release, build the draft from the intended head and add `--release-version V --release-head SHA`
  to the install check. It verifies the installed launcher's candidate stamp and prints an
  `AMD_LINUX_RELEASE_RECEIPT` after the install, answer, and cleanup succeed. Set the repository
  variable `AMD_LINUX_RELEASE_RECEIPT` to that line before running the publishing workflow for that
  version and commit.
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
