# The two install modes

Developer notes behind the "two install modes" rule in `AGENTS.md`. Spec: `specs/DREAMFERENCE_SETUP.md` §3.2–§3.3, which lists what was verified (a scratch home here) and what was not (a second machine).

## A checkout and a release install

There are two ways Ragon gets onto a machine, and the package must work in both.

- A **checkout** (`pip install -e .`, `ragon-admin codex build`) has `codex/`, `codex-patches/` and the crates beside the package.
- A **release install** (`install.sh` at the repository root, attached to each release) has the wheel in a virtualenv of its own and the release's prebuilt binaries in `~/.local/share/dreamference/ragon/bin`, with nothing beside the package.

`CodexBrandedBuilder.has_source()` and `DesktopRunner.has_source()` tell them apart: without source, installed binaries count as current and `codex build`/`desktop build` say what to do instead; `desktop run` opens the installed `ragon-app` and `desktop status` reports it. Earlier, nothing had ever been installed from a release, and `ragon-admin run` on one installed rustup and then died on the missing `ragon-web-rs/`. Anything new that reaches for a path under `REPO_ROOT` needs the same guard.

A file a command needs on both kinds of install lives inside the package and is named in `setup.py`'s `package_data`; a wheel carries nothing else that is not Python. The code index's pins (`dreamference/cli/code_index_pins/`: `code-index.sha256` and the npm lockfile) live in the package, not in `ragon-code-rs/`, so `ragon-admin code setup` works on a release install; `test_a_release_wheel_carries_the_pins_and_code_setup_reads_them_from_it` builds the wheel as the release does and reads them from it.

## `install.sh`

`install.sh` downloads exactly what `ragon update` does (`ragon-rs/src/update.rs`: same asset names, same checksum file), so the two stay one mechanism. On a GB10 it also installs `ragon-admin` and, unattended (one sudo password at most, at the start; SETUP §3.2.1), applies `host setup --yes`, the docker group, lingering, `node enable --yes`, the model download and `server start`, offering system updates as its one question.

The desktop app comes with the client on every platform (owner rule 2026-12-01). On a Mac `install.sh` installs it from the release's dmg; on Linux it unpacks the release's `ragon_<version>_<arch>.deb` (`dpkg-deb -x`, checked against `SHA256SUMS`) into `app/` in the install folder, links `ragon-app` onto PATH, writes a user launcher entry and runs the sandbox-profile script only where it needs no password (root or `sudo -n`; otherwise it prints the one command); and `install.ps1` on Windows runs the release's NSIS installer silently (`--no-app` / `-NoApp` leaves it out; SETUP §3.2, the owner's decision). Both are fetched by the script, so they carry no quarantine mark or Mark of the Web and the unsigned builds open without Gatekeeper's or SmartScreen's dialog. Each records the app it installed (`desktop-app` beside the install folder's `bin`: `path=` and `version=`), and `ragon update` updates a recorded app (the dmg, the NSIS installer or the `.deb`) from the same release under the same checks (signed `SHA256SUMS`, downloaded by `ragon` itself), unless it is running; an app installed by hand has no record and is left alone, and a record whose app is gone is dropped.

A GB10 is recognised by arm64 and `nvidia-smi` naming it, or the GPU's PCI id `10de:2e12` where no driver answers yet; never the vendor, since each of the eight GB10 machines names itself differently in DMI and this one says `GX10` (SETUP §3.5).

## `HostSafetySetup`

`HostSafetySetup` (`vllm_server/host_safety_setup.py`) applies what `check_host_safety()` only printed, taking every reading from the check's own helpers; it resizes swap only when it is the single `/swap.img`, and its sudo path is covered by tests alone, since this machine already passes. See [host-safety.md](host-safety.md).

## The Strix Halo Linux node

The `install.sh --role node` path on Ubuntu 24.04 x86-64 with a Ryzen AI Max (`gfx1151`). Differences from the
GB10 node, the memory checks and the kernel floors: [Linux node on Strix Halo](amd-linux-node.md). Setup: [Linux on AMD Ryzen AI Max](../nodes/amd-linux.md).

## The Windows node (0.9.10.1)

`install.ps1 -Role node` installs the Windows node from Ragon 0.9.10.1 (spec `specs/DREAMFERENCE_WINDOWS_NODE.md`). In 0.9.10 the role was refused with one line, "the Windows node comes in Ragon 0.9.10.1" (owner ruling 2026-12-15), and the node's own box proofs set `RAGON_WINDOWS_NODE_EARLY=1`; the refusal and that variable are gone. Tests: `tests/windows/install-fit.tests.ps1`, `tests/test_install_node_ps1.py`.

What a Windows node needs of its PC and a Mac node of its Mac (tracker #4442): at its end the installer runs `ragon server setup` from the installed node folder. `ragon-rs/supervisor/src/host_setup.rs` holds the report, the one question, the order (old values in the record first, then the change, then a second reading) and the exit codes, for both systems; `host_setup_windows.rs` and `host_setup_mac.rs` read and change. Both installers run it with `--plan` when nobody can be asked, and with `--yes` for `-HostSetup` or `--host-setup`. `ragon server setup --plan --readings FILE` reports on readings from a file (`"system": "mac"` or `"windows"`). Linux nodes keep `ragon-admin host setup`.

The Windows network (tracker #4441) is read and set through `network_setup_windows.rs` and its script: the category of the connected network (NLM) and one firewall rule per connection, `Ragon-Node-<service>-TCP-Setup-<adapter>-<network>`, for the engine program and port of the installed service, this local subnet only. A node that is not advertised leaves the network alone. For a later network the report has a line of its own; its yes registers the scheduled task `Ragon network setup` (NetworkProfile event 10000, as SYSTEM), which runs the installed `ragon.exe server setup --network-connected`. That acts only while `%ProgramFiles%\Ragon-Node-Settings\host.json` holds that yes, only on a cable network the record does not name yet, and records the old values first.

Graphics memory and page file for the Advisor (tracker #4440) are in that report and come last, because they restart the PC. `ragon server memory` sets them alone.

- **Decision, question, order and check** are in `ragon-rs/supervisor/src/memory_setup.rs`, which runs on every system. `ragon server memory --plan --readings FILE` decides on readings from a file.
- **The numbers** are the Advisor planner's, in `ragon-rs/vectors/advisor/windows-node-memory.json`. `tests/test_windows_node_memory.py` holds them to the planner and to the sizes the engine names. The engine stops at the graphics memory before it names a page file size, so the rule is asked with the memory Windows will have after the change.
- **This computer** is read and changed in `memory_setup_windows.rs`. The graphics memory comes from DXGI, as in the engine.
- **The graphics memory is set by `ragon-graphics-memory.exe`**, a separate program in the engine archive (`scripts/package_windows_engine.ps1` packs it from the staged engine folder). It is built with AMD's ADLX kit and comes as a built file only: the kit's headers and sources, and the program's own source, are in no public repository, and nothing of them may be added here. `read` prints `present_mib N` and an `option_mib N` for each size; `set N` sets one, and the driver restarts Windows at once. Only the copy in `%ProgramFiles%\Ragon\current\engine` is started. Without it, or when the driver refuses, the person is told what to choose in AMD's program.
- **After the restart** the service writes to `supervisor.log` whether both values hold, and `ragon server status` prints it. There is no scheduled task for it: only the installed program runs with more rights than the user has.
- **The record** `%ProgramFiles%\Ragon-Node-Settings\memory.json` keeps the values from before the first change (`before`) and what was set last (`set`). It is outside `%ProgramFiles%\Ragon`, which an uninstall removes.
- **Exit codes**: 0 already right or restarting, 1 failed, 2 wrong words, 3 nobody said yes, 4 refused with the reason.
- **On a real PC**: `tests/windows/node-memory-proof.ps1`, in five steps. Three of them restart it.

## The Mac node (0.9.10.1)

From Ragon 0.9.10.1 `install.sh --role node` on macOS installs the Mac node (`specs/DREAMFERENCE_MAC_NODE.md` §6; in 0.9.10 it was refused with "the Mac node comes in Ragon 0.9.10.1", and the node's own proofs set `RAGON_MAC_NODE_PREVIEW=1`, which is gone); `--role node --dry-run` runs the checks and prints every step, needs no flag, no password and no network, and changes nothing. The checks come first and every refusal ends "Nothing was installed.": an Apple M3 or later chip (an M1 or M2 is refused, as the engine refuses it; M5 and later run at full speed, M3 and M4 slower), macOS 27.2 or later (`MAC_MIN_MACOS`, equal to the `apple-m5` `min_os` in `scripts/fit/fit.sh`), memory (M3 and M4 need at least 48 GB; an M5 or later is refused only when macOS does not report a size: below 36 GB the `small_memory_warning` of `ragon-rs/vectors/metal-recipes.json` is said, 48 GB gets the little-room warning, and from 32 GB to below 48 GB the installer adds that the fit check counts the Mac as client only), the Command Line Tools. FileVault, Remote Login, the GPU working-set cap, the power source and cable or Wi-Fi are reported. The installer's memory rule is not the fit table's tier, so the fit's "client only" for an M5 Mac below 48 GB does not stop the node; `test_the_constants_equal_the_recipes_the_fit_table_and_the_registry` keeps the constants equal to their sources.

The install then, with one sudo asked at the start: the engine tarball (`scripts/mac_engine_tarball.py`) checked against the signed `SHA256SUMS` before anything is placed, unpacked root-owned under `/usr/local/lib/ragon/engine-<version>` (linked as `engine`) with a root-owned `ragon`; the hidden role account `_ragon` and `/Library/Application Support/Ragon/node` (the daemon's state directory, `STATE_DIR` in ragon-rs/supervisor/src/macos_launchd.rs); the model into `node/model` (the pinned NVFP4 snapshot, listed by the Hub's tree API), `state/drafter` and `state/drafter/sparse-head` (the layout `ragon-rs/src/mac_engine.rs` reads), each file to `.part`, resumed with `curl -C -`, checked against its sha256 and renamed, with the free space checked first (`--no-model` skips it); then `ragon server install` (the LaunchDaemon `ai.dreamference.ragon-node`) and one egress audit. The tests (`tests/test_install_mac_node.py`) run it against stand-in Mac tools with `RAGON_MAC_STATE`, `RAGON_MAC_PREFIX`, `RAGON_MAC_ASSETS` and `RAGON_HF_ENDPOINT` re-pointing the places and sources.
