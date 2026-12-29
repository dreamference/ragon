# The Ragon service, engine sections (part file)

**Status:** the engine writer's sections of `specs/DREAMFERENCE_RAGON_SERVICE.md`; the node writer joins them into that document and this file then goes. **Tracker:** #5426. Spec only, nothing here is built unless a sentence says so and names the file.

**How to read this.** `[A1]` to `[A20]`, `[B1]` to `[B20]` and `[C1]` to `[C8]` are the owner's 48 answers of 2026-12-29 (22:19Z, 22:23Z, 22:28Z). `S10.1` is rule 1 of section 10. MUST is a gate: its test is named behind it, and unless the text says that the test exists it is to be written, by the other model family, before the code. `[D1]` is a maker's document and `[M1]` a measurement; both lists are at the end. **Guess** marks what neither supports.

Names and folders are those of sections 2 to 4: the service `ragon-node`; the accounts `ragon` (Linux), `_ragon` (Mac) and `NT SERVICE\ragon-node` (Windows); the state folder `/var/lib/ragon`, `/Library/Application Support/Ragon` or `%ProgramData%\Ragon` with `models/`, `keys/`, `parts/<part>/` and `run/`, called `STATE` here. The supervisor is the crate `ragon-rs/supervisor`.

## 10. The model server as a child

### 10.1 What exists and what changes

| | Linux | Mac | Windows |
|---|---|---|---|
| Today | A container started by `ragon-admin server start` from the person's account (`vllm_server_manager.py`); the person's folders are mounted into it | `ragon-serve`, child of the LaunchDaemon `ai.dreamference.ragon-node` under `_ragon` (`macos_launchd.rs`) | `ragon-serve`, child of the service `ragon-node` under a virtual account (`windows_service.rs`) |
| Under the service [A13, A14, B18] | The same container image and engine arguments, started by a root-owned system unit, running inside as `ragon` | The same child; it listens on loopback only | The same child; it listens on loopback only |

The Mac and Windows nodes already have the shape that the owner chose. Linux is the large move.

### 10.2 Rules for every system

- **S10.1** The model server MUST be a child of the one supervisor: nothing else starts, restarts or stops it. `ragon-admin server start`, `stop` and `restart` ask the supervisor. *Test:* `tests/test_service_model_server.py::test_every_server_command_goes_to_the_supervisor`
- **S10.2** It MUST run as the service account, never as root, as an administrator or as a person. *Test:* `tests/test_service_model_server.py::test_the_engine_process_belongs_to_the_service_account`
- **S10.3** It MUST listen on loopback only. The door (section 5) gives the network its answers, and clients on the machine keep port 8000 with the same API [A15, B4]. This ends the `0.0.0.0` of the Mac and Windows engine lines. *Test:* `tests/test_service_model_server.py::test_the_engine_listens_on_loopback_only`
- **S10.4** The engine arguments MUST be those that the registry gives for the model and the machine. The move changes who starts the engine, not how it answers. *Test:* `tests/test_service_model_server.py::test_the_service_launch_equals_the_registry_launch`
- **S10.5** The child MUST report one of `waiting` (with the reason), `starting`, `serving`, `stopping`, `stopped` and `failed` (with the reason) to the one status. `serving` needs an answer of `/v1/models` that names the expected model; an open port is not enough. *Test:* `ragon-rs/supervisor/src/model_child.rs::serving_needs_the_expected_model`
- **S10.6** After an unexpected end the supervisor MUST start it again with a growing wait. After 3 memory kills in a row, each within 30 minutes of a start, it MUST leave the server `failed` and name the way out. This is today's Windows rule (`host_watch.rs`, `MAX_KILLS`, `KILL_WINDOW`), now for all three systems. *Test:* `ragon-rs/supervisor/src/model_child.rs::three_quick_memory_kills_end_the_restarts`
- **S10.7** A stop MUST let running answers finish for at most 30 seconds, then end the engine, and report `stopped` only when the process is gone and its memory is free. *Test:* `ragon-rs/supervisor/src/model_child.rs::stopped_means_gone_and_memory_free`
- **S10.8** When the supervisor dies, the engine MUST die with it, so that no engine runs unwatched. Mac: `macos_guard.rs`, as today. Windows: the Job Object with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` [D1], as today. Linux: the part unit is bound to the service's unit with `BindsTo=` and `After=`, which stop it also when the other ends unexpectedly [D16]. *Test:* `tests/test_service_model_server.py::test_the_engine_ends_with_the_supervisor`
- **S10.9** Every account of the machine can open a loopback port, and the owner wants the inner ports for the service only [C5]. So the engine MUST refuse a request without the key that the supervisor makes anew at each start and gives to the door and the engine through files that only the service account reads. *Test:* `tests/test_service_model_server.py::test_another_account_gets_nothing_from_the_engine_port`

### 10.3 Linux: the container without giving root away

Membership in the `docker` group is root: Docker says the group "grants root-level privileges to the user" [D2], and that whoever controls the daemon can mount any host folder into a container [D3]. The service account may not have that [A8]. So:

- **S10.10** The account `ragon` MUST NOT be a member of `docker` and MUST NOT be able to open Docker's socket. *Test:* `tests/test_service_linux_container.py::test_the_service_account_cannot_reach_docker`
- **S10.11** The container MUST be started by one root-owned unit, `ragon-part-model.service`, whose text is fixed at install. It runs one root-owned launcher, `/usr/local/lib/ragon/bin/ragon-part-run model`. *Test:* `tests/test_service_linux_container.py::test_the_part_unit_is_the_fixed_text_and_only_root_can_write_it`
- **S10.12** The launcher MUST take only names from the service: a model, a recipe and a set of weights, each of which has to be in the root-owned release list. It MUST build the whole `docker run` line itself. An unknown name, a path, an image, a mount or a free argument is refused before Docker is called. *Test:* `tests/test_service_linux_container.py::test_the_launcher_refuses_everything_but_listed_names`
- **S10.13** The supervisor MUST be allowed to start, stop and restart the part units and no other unit. This is one polkit rule for the account `ragon`: with `org.freedesktop.systemd1.manage-units` systemd may pass the unit's name and the verb to polkit [D4]. The rule MUST refuse when either is missing. *Test:* `tests/test_service_linux_container.py::test_the_service_account_manages_part_units_only`
- **S10.14** The container MUST run with `--user` set to the account's numbers, all capabilities dropped and `no-new-privileges`, with `STATE/models` mounted read-only and `STATE/parts/model` writable. No folder of a person is mounted. *Test:* `tests/test_service_linux_container.py::test_the_container_line_has_no_home_no_root_and_read_only_weights`
- **S10.15** The image MUST be named by digest from the release list. *Test:* `tests/test_service_linux_container.py::test_the_image_is_pinned_by_digest`
- **S10.16** NVIDIA devices MUST be given to the container by CDI. NVIDIA documents that a container whose cgroups systemd manages can lose its GPUs at a `systemctl daemon-reload`, and names CDI as a way to prevent it [D5]. Every install and update of the service reloads units, so today's `--gpus all` can cost a running server its GPU. NVIDIA speaks of certain systems and versions; step E7 measures ours. *Test:* `tests/test_service_linux_container.py::test_the_gpu_is_passed_by_cdi`
- **S10.17** The container MUST have the restart policy `no`; the supervisor alone restarts it. *Test:* `tests/test_service_linux_container.py::test_docker_never_restarts_the_part`

**To measure first.** Today's image runs as root inside and keeps its caches under `/root/.cache`. That it runs as an ordinary account, with the caches in `STATE/parts/model`, is a **guess** for the NVIDIA and the AMD image. If one cannot, the repair is in the image; `ragon` in the `docker` group or a root engine is not a way out.

### 10.4 Mac and Windows

- **S10.20** The engine MUST be a plain program from the installed release, in a folder that only root or an administrator can write, started by the supervisor after a check against the release's list of sums. *Test:* `ragon-rs/supervisor/src/model_child.rs::a_changed_engine_program_is_not_started`
- **S10.21** Setup MUST NOT make the engine depend on a signed-in person: no launchd agent, no automatic login, no per-user task. For the Mac's automatic login this rule is in force once step E1 has passed; until then the owner's decision of 2026-12-04 (MAC_NODE §4.2) stands (Q1). *Test:* `tests/test_service_model_server.py::test_setup_needs_no_signed_in_person`

What is shown, and what is not:

| Claim | State |
|---|---|
| Mac: a boot job under a hidden account, nobody signed in, gets the GPU and nearly all of its working-set limit | Shown, macOS 27.2, short run [M1] |
| Mac: the installed node serves after a power cut, nobody signed in | Shown [M2] |
| Mac: a **long** prompt under the boot job, nobody signed in | **Open.** Programs started over ssh at the login window were ended by the GPU watchdog ("Impacting Interactivity") [M3]. Whether that also meets a boot job is not measured. Step E1 measures it before anything rests on it; question Q1 |
| Windows: the service serves after a boot, nobody signed in | Shown on an AMD node [M2]; open on an NVIDIA node |
| Linux: the container from a system unit as `ragon`, nobody signed in | Open; step E7 |

## 11. One memory budget, host safety and the start at boot

### 11.1 Why the budget is a ledger and not a limit of the system

The owner wants one budget for every child on every system [B16]. No system can enforce it with one switch:

- On a DGX Spark what the engine allocates on the GPU is host memory outside every cgroup, so a memory cap on the container does not count it (`docs/dev/host-safety.md`, "ragon-serve froze node-b").
- A container is not in the cgroup of the unit that called `docker run`. Docker puts it under `system.slice` with the systemd driver, or under the slice that `--cgroup-parent` names [D6].
- Windows Job Objects limit committed virtual memory [D7], not GPU memory.
- launchd's `ResidentSetSize` only makes the system prefer to take memory from that job [D8]; it is not a cap.

So the supervisor holds a **ledger**, and each system enforces the part of it that it can.

### 11.2 The ledger

- **S11.1** Every child MUST have a claim before it starts: the model server's from the engine's own plan (`--plan-only`, `planned_bytes`) plus its load peak; an advisor stage's from its manifest; any other child's from the cap in its part file. A child without a claim is not started. *Test:* `ragon-rs/supervisor/src/ledger.rs::a_child_without_a_claim_is_not_started`
- **S11.2** A start MUST be refused unless both hold: the claims of everything that runs or starts, plus this one, plus the host reserve fit the machine's memory; and this claim fits what is available now above the reserve. The refusal names every line of the sum. *Test:* `ragon-rs/supervisor/src/ledger.rs::a_start_past_the_budget_is_refused_with_the_sum`
- **S11.3** The host reserve MUST be at least today's for the platform: on Linux 16 GiB beside `ragon-serve` (`RAGON_SERVE_HOST_RESERVE_MIB`) and 12 GB beside another engine (`HOST_MEMORY_RESERVE_GB`); on Windows never less than the watchdog's resume mark of 10 GiB (`host_watch.rs`); on the Mac the recipe's reserve. *Test:* `ragon-rs/supervisor/src/ledger.rs::the_reserve_is_never_below_todays`
- **S11.4** Starts MUST take turns through the ledger: two children never load on the same free memory. *Test:* `ragon-rs/supervisor/src/ledger.rs::two_starts_never_count_the_same_memory`
- **S11.5** At most one **large** child (the model server or an advisor stage) MUST run on a machine. A machine that holds a stage starts no model server and none of the parts that [advisor.md](../docs/dev/advisor.md) excludes there. *Test:* `ragon-rs/supervisor/src/ledger.rs::a_stage_and_a_model_server_never_run_together`
- **S11.6** Node jobs and Night Shift work run as a person (section 6) but MUST draw their cap from the same ledger. *Test:* `ragon-rs/supervisor/src/ledger.rs::a_job_draws_its_cap_from_the_ledger`
- **S11.7** The service cannot stop a person's own programs, such as the code index, which `server start` stops today. So it MUST publish `STATE/run/memory.json`, readable by everyone, with `loading`, the free budget and a time, and the indexers MUST pause while it says `loading` or shows no room. *Test:* `tests/test_service_memory.py::test_the_indexers_pause_while_the_service_loads`
- **S11.8** On a machine with a separate graphics card there MUST be a second ledger for the card's memory, with the two rules named D1 and D2 in [RAGON_RTX_NODES](./DREAMFERENCE_RAGON_RTX_NODES.md) §5.2 (its numbering, not this list of sources). On an AMD machine the memory that the firmware set aside is its own line and is never counted as host memory. *Test:* `ragon-rs/supervisor/src/ledger.rs::card_memory_and_host_memory_are_two_budgets`

### 11.3 What each system enforces

| | Before a load | During a load and while serving | A small child over its cap |
|---|---|---|---|
| Linux | The ledger, then the checks of `check_host_safety()`: swap, the `sysctl` values, `earlyoom` or `systemd-oomd` | Pressure from `/proc/pressure/memory`, which also offers triggers to wait on [D9], and a floor of available memory | `MemoryMax=` and `MemorySwapMax=0` on its unit [D10]; for a container `--memory` with the same `--memory-swap` |
| Mac | The ledger, then the checks of [MAC_NODE](./DREAMFERENCE_MAC_NODE.md) §4.3 | The system's memory-pressure events [D11], swap growth, a sample each second | The footprint is sampled each second; over the cap the process group is ended |
| Windows | The ledger, then the resume mark | `GlobalMemoryStatusEx` every 0.5 s: under 8 GiB for 3 s is a trip, as today | A Job Object of its own with a memory limit, nested in the service's [D30] |

- **S11.10** Both layers MUST stay on every system: a check that refuses before a load, and a watch that ends the engine during one (the host-safety rule of AGENTS.md). *Test:* `tests/test_service_memory.py::test_both_layers_run_on_every_system`
- **S11.11** No large child may start unless the watch already runs and has read a value. *Test:* `ragon-rs/supervisor/src/ledger.rs::no_watch_no_load`
- **S11.12** On a trip the watch MUST end one child: the one that is loading; else the one that is over its claim; else the large one. It never ends a process that it did not start. *Test:* `ragon-rs/supervisor/src/watch.rs::a_trip_ends_one_child_in_the_fixed_order`
- **S11.13** On Linux the watch MUST hold, from the start of the container, a process file descriptor of the container's first process, checked against the container's full id in the cgroup name, and a trip MUST send `SIGKILL` through it. The supervisor cannot ask Docker (S10.10), so the root launcher of S10.11 opens the descriptor and hands it over as an open file on a local socket; without it the part counts as not started and is stopped. The engine runs as the same account, so the signal needs no root and no Docker. When the first process of a PID namespace ends, the kernel kills all the others [D12], and the descriptor cannot come to mean another process [D13]. This keeps the rule of `psi_watchdog.py`: never a signal to a number from a list, never a container by its name. Stopping the part unit comes second. *Test:* `ragon-rs/supervisor/src/watch.rs::the_kill_goes_through_the_held_descriptor`
- **S11.14** The supervisor MUST be the last to be ended and MUST allocate nothing on the kill path: `OOMScoreAdjust=-900` on Linux (-1000 would switch the killing off [D25]), memory locked at start where the system allows it. *Test:* `ragon-rs/supervisor/src/watch.rs::the_kill_path_allocates_nothing`
- **S11.15** Setup applies the host settings once, as root (today's `ragon-admin host setup`). The supervisor MUST only read them, and with an unsafe one it MUST leave the server `waiting` with the one command that repairs it. *Test:* `tests/test_service_memory.py::test_an_unsafe_host_leaves_the_server_waiting_with_the_command`

That Docker's default AppArmor profile lets an ordinary process of the same account signal the container is a **guess**, measured in step E7. If it does not, S11.13 falls back to `cgroup.kill`, which kills a cgroup with everything that starts in it meanwhile [D14], opened by the root launcher and handed over as an open file.

### 11.4 The start at boot, before anybody signs in

| Order | Step | Goes on when |
|---|---|---|
| 1 | The system starts `ragon-node` [A3]: `WantedBy=multi-user.target`; a LaunchDaemon with `RunAtLoad` [D8]; `SERVICE_AUTO_START`, which the service manager starts at system boot [D15] | At once; it waits for no sign-in and no network |
| 2 | The door opens and answers every model request with 503, `starting`, and `Retry-After` | At once |
| 3 | The ledger enters the claims of every part that is on | At once |
| 4 | The watch reads a first value and the host check passes | Both, else `waiting` with the reason |
| 5 | The weights are there, checked by size and by the record of their hashes (S12.4) | Else `waiting` |
| 6 | The large child loads | `serving` or `failed` |
| 7 | The small children start, one after another, within their claims | After step 6, so that the load has its room |

- **S11.20** After a restart with nobody signed in, a client on another machine MUST get an answer of the model on each of the three systems, within 180 s of the start of the system for the default model. 180 s is the limit of G1 in MAC_NODE §8, used here for all three. *Test:* `tests/test_service_boot.py::test_the_run_script_refuses_a_console_user`, and the run on machines of step E9.
- **S11.21** No step may wait for a person, a desktop, a user's keychain or a file in a home. *Test:* `tests/test_service_boot.py::test_no_start_step_needs_a_home_or_a_session`
- **S11.22** On Linux the service MUST name its folders with `RequiresMountsFor=`, which adds the needed mounts as requirements and orders the unit after them [D16]. The part unit MUST come after `docker.service`, and the supervisor MUST NOT, so that a broken Docker still leaves a door and a status. *Test:* `tests/test_service_boot.py::test_the_unit_waits_for_its_disk_and_not_for_docker`
- **S11.23** A step that fails MUST be tried again with a growing wait of at most 60 s. The door stays open meanwhile. *Test:* `ragon-rs/supervisor/src/boot.rs::a_failed_step_is_tried_again_and_the_door_stays_open`
- **S11.24** The small children MUST still start when the large one is `waiting` or `failed`. *Test:* `ragon-rs/supervisor/src/boot.rs::small_children_start_without_a_model`

**Encrypted disks.** A Mac with FileVault starts nothing of ours before somebody unlocks it (MAC_NODE §4.2, MN3); a Linux or Windows machine that asks for a disk password is the same. "Before anyone logs in" cannot mean "before anyone unlocks the disk". For a planned restart a Mac has `fdesetup authrestart`, whose manual warns that it reduces FileVault's protection meanwhile [D17]; the service never uses it unasked.

- **S11.25** Setup and status MUST say when the disk waits for a person at a start. *Test:* `tests/test_service_boot.py::test_setup_says_when_the_disk_waits_for_a_person`

## 12. Weights in the service folder

### 12.1 The folder

`STATE/models/` belongs to the service account [A4]:

```text
models/
  sets/<name>/<revision>/manifest.json   # path, size, SHA-256 and chunk hashes of every file
  sets/<name>/<revision>/files/...       # what the engine is given
  incoming/<revision>/...                # .part files and the list of chunks that are there
  private/<name>/...                     # adapters
```

- **S12.1** Published weights MUST be readable by every account of the machine and writable by the service account only. *Test:* `tests/test_service_weights.py::test_people_read_the_weights_and_only_the_service_writes`
- **S12.2** `private/` MUST be readable by the service account and administrators only: an adapter can hold what it learned from somebody's files. *Test:* `tests/test_service_weights.py::test_adapters_are_not_readable_by_everyone`
- **S12.3** A set MUST appear in `sets/` whole, by one rename after every file has passed its hash. The engine is never given a path in `incoming/`. *Test:* `tests/test_service_weights.py::test_a_set_appears_only_when_every_file_passed`
- **S12.4** The supervisor MUST check a set before every load by size, change time and the recorded hashes, and re-read the bytes after an update, after a move, on request and when size or time changed. A set that fails is not served. *Test:* `tests/test_service_weights.py::test_a_changed_weight_file_is_not_served`
- **S12.5** Another disk is allowed by one setting, `models_dir`, that only an administrator changes. The rules of this section hold there, and S11.22 names that disk too. *Test:* `tests/test_service_weights.py::test_another_models_folder_keeps_every_rule`

### 12.2 The move from a home, once, without a download

Today a Linux node keeps weights in the person's Hugging Face cache and in `~/.cache/dreamference`. A Mac or Windows node already keeps them in `STATE`; there the move is a change of folder and rights within `STATE`.

The hard part is trust. The home belongs to a person, so any path in it can turn into a link while root looks, and a program that has a file open for writing can still change it after its owner was changed. Hence no renaming of the person's file, and no path of a home opened by root.

- **S12.10** The person's own process (`ragon update`) MUST open each source file and hand it over as an open file; on Windows it sends the bytes through the named pipe. Neither root nor the service opens a path in a home. *Test:* `tests/test_service_weights_move.py::test_no_privileged_process_opens_a_path_in_a_home`
- **S12.11** The service MUST make a new file of its own from it: a copy-on-write clone where the file system has one (`FICLONE` on Linux, `fclonefileat` on the Mac, which takes the open file and no path; both only within one file system [D18, D19]), else a copy. The service makes it, without root, so the new file belongs to the service. *Test:* `tests/test_service_weights_move.py::test_the_moved_file_is_a_new_file_of_the_service`
- **S12.12** The hash MUST be taken from the new file and compared with the release's manifest. A file that fails is dropped, the source stays, and only that file is downloaded, after the update has said so. *Test:* `tests/test_service_weights_move.py::test_a_damaged_file_stays_and_only_it_is_fetched`
- **S12.13** Files MUST be moved one at a time, and a source deleted, by the person's process, only once its copy has passed and is on disk. So the move needs room for the largest file and not for a second set. With less room it stops before the first change and names the missing amount. *Test:* `tests/test_service_weights_move.py::test_the_move_needs_room_for_one_file_only`
- **S12.14** The move MUST go on after an interruption where it stopped, with no download and no lost file. *Test:* `tests/test_service_weights_move.py::test_a_cut_move_goes_on_without_a_download`
- **S12.15** Only files that the manifest names MUST be moved. Everything else in the cache is the person's and is not touched. *Test:* `tests/test_service_weights_move.py::test_other_models_in_the_cache_stay`
- **S12.16** In place of each moved file the person's process MUST leave a link to the new one, so that other programs of the person find it. Uninstall removes those links, or puts the files back if the person keeps the weights. *Test:* `tests/test_service_weights_move.py::test_the_old_place_leads_to_the_new_file`
- **S12.17** Going back to the old way, possible for one version [A19], MUST bring the files back by the same steps in the other direction, without a download. Links alone are not enough: the old version mounts the home's cache into its container, where a link to `STATE` leads nowhere. *Test:* `tests/test_service_weights_move.py::test_the_way_back_restores_the_files_without_a_download`

The old server keeps running until the new files have passed. Then it stops, the service loads, and only an answer of the service ends the move. If none comes, S12.17 runs and the old server starts.

### 12.3 From node to node

Section 5 has the transport [C6]. The engine's part:

- **S12.20** A manifest MUST list each file's chunks of 64 MiB with their SHA-256, and the hash of the manifest MUST be in the signed release list or come from the paired primary. *Test:* `tests/test_service_model_sync.py::test_a_manifest_that_nobody_vouches_for_is_refused`
- **S12.21** A receiver MUST ask only for the chunks it lacks, check each before it counts, keep them over a restart, and check the whole file at the end. *Test:* `tests/test_service_model_sync.py::test_a_cut_sync_fetches_only_the_missing_chunks`
- **S12.22** An advisor stage's files have holes. The holes MUST be described in the manifest, not sent, and be holes again at the receiver. *Test:* `tests/test_service_model_sync.py::test_holes_are_described_and_not_sent`
- **S12.23** A sync MUST yield: one at a time, and slower while the node answers a request. *Test:* `tests/test_service_model_sync.py::test_a_sync_yields_to_answers`

64 MiB is a choice, not a measurement; step E12 may change it.

## 13. The three-Mac advisor stage, the first service

### 13.1 What it is

One model is spread over three Macs, one stage each. Each stage is a child of the service that the Mac already has: the LaunchDaemon `ai.dreamference.ragon-node` under `_ragon`. There is no root process and no relay [A1]. Answer A1 calls the stage itself the system service, and the report [M4] proposes a launchd job of its own for it. The later answer B2 wants one supervisor per machine that starts the parts as its children, so this text makes the stage such a child: there is no job file for the stage. The account and the access to the network are the same either way (second row of 13.2). Question Q5. The relay (`ai.dreamference.advisor-link`, `link_relay.py`, `mac_link_job.py`) never lands [A5]. The run of 2026-12-30 with the relay is evidence for the model chain only, and the relay is removed from every Mac after it [A6].

**Release** [A5]: 0.9.12 if steps E1 to E3 are proven before that release is ready, else 0.9.13. The first step keeps the stage port 7611 (`LINK_PORT`), because the front port is not there yet; with step E10 it goes.

### 13.2 What the measurements prove, and what they leave open

Apple writes that macOS allows local network access to "Any daemon started by `launchd`", to any program running as root and to command-line tools from Terminal or SSH, and that the exception does not apply to launchd agents [D20]. It also lists that listening for and accepting incoming TCP connections needs no permission.

Measured on 2026-12-29 [M4]: one connection a second to the ssh port of another Mac over Wi-Fi, a success being the first bytes of the far side. "Good of tried", counted while the network was up:

| Who runs the program | ssh closed, macOS 26.7.3 | After a sign-out | After a restart | ssh closed, macOS 27.2.1 |
|---|---|---|---|---|
| System job, hidden account made as the installer makes `_ragon` | 52 of 52 | 35 of 35 | 18 of 18 | 30 of 30 |
| A program that this job starts | 50 of 50 | 35 of 35 | 18 of 18 | 30 of 30 |
| System job of root (control) | 51 of 51 | 35 of 35 | 18 of 18 | 30 of 30 |
| System job under the person's account (control) | 0 of 54 | 0 of 38 | 0 of 22 | 0 of 32 |
| The person's detached program (control) | 0 of 60 | 0 of 40 | ended by the restart | 0 of 36 |
| Incoming, to the hidden account's job | 20 of 20 | not measured | not measured | 20 of 20 |

Over the whole run on 26.7.3 the hidden account had 1000 good connections and 7 failures, all 7 before the network was up after the restart. The person's job had 1 good one of 1091, in the second in which the sign-in session changed. On macOS 27.3.1 only the controls were measured: the person's account as a system job got 0 of 12, root 12 of 12 [M6].

**Proven:** a system job under a hidden account, and a program that it starts, reach another Mac without root, without a relay and without a click, with ssh closed, after a sign-out and after a restart. The second row carries the design of 13.1, where the stage is a child.

**Open, all in step E1:**

- Nobody signed in. After each sign-out and after the restart the Mac signed its person in again within seconds, so no count was taken at the sign-in window.
- The hidden account on macOS 27.3.1.
- The released stage program with a model, and one connection held for hours. The test program was small and made short connections.
- A direct cable (169.254.0.0/16), Thunderbolt and IPv6.
- The macOS firewall switched on.

**Where Apple's text and the measurement differ, the measurement governs.** A launchd system job whose `UserName` is the signed-in person's account is a daemon by Apple's words and was refused. The accounts 70, 401 and 402 passed and 501 did not. Where the line lies is not documented, so an update of macOS may move it. Apple also writes that macOS keeps the state for each user account; that this is the cause is a **guess**. Hence S13.1 and S13.3.

- **S13.1** The stage MUST run under the hidden service account, with a number from 401 to 499 as the installer gives it, never under a person's account and never as root. The stage has no job of its own: setup refuses to go on when the job of `ragon-node` names any other account, and the supervisor refuses to start a stage when it runs under one. *Test:* `tests/test_service_mac_stage.py::test_the_stage_runs_only_under_the_hidden_account`
- **S13.2** Nothing of Ragon may work around macOS's question. It MUST NOT write the settings `AllowedEthernetLocalNetworkAddresses` or `AllowedWiFiLocalNetworkAddresses`, which switch the protection off for every program [D20], nor touch the permission database, nor install a profile. If a later macOS asks for the service, setup says so, status names it, and a person answers. *Test:* `tests/test_service_mac_stage.py::test_nothing_writes_local_network_settings`
- **S13.3** Each start MUST try to reach the next Mac before it loads the weights, and status MUST tell three cases apart: "waiting for the network" (the boot job started 8 s before the network in [M4]), "macOS refuses this Mac's service the local network" (`No route to host` for a neighbour that is announced), and "the next Mac does not answer". None of them ends the process. *Test:* `tests/test_service_mac_stage.py::test_the_three_reasons_for_no_neighbour_are_told_apart`

### 13.3 The stage as a child

- **S13.10** A Mac's service MUST have one role, `model-server` or `advisor-stage`, written by an administrator's command. The role decides which large child starts (S11.5), so setup no longer holds the model server off with `sudo`. *Test:* `ragon-rs/supervisor/src/stage_child.rs::the_role_decides_the_one_large_child`
- **S13.11** The supervisor MUST start `ragon-mac-stage` with the options, and read its exit codes, as agreed in `tests/data/mac_stage_options.json`. Exit 64 is `failed` and is not tried again; 75 is `waiting` and is. *Test:* `ragon-rs/supervisor/src/stage_child.rs::the_agreed_exit_codes_have_one_meaning`
- **S13.12** A stage MUST start at boot without a new setup. (With the relay design no stage ran after a restart until setup had run again.) *Test:* `ragon-rs/supervisor/src/stage_child.rs::a_boot_starts_the_recorded_stage`
- **S13.13** The Macs start in any order. A stage MUST wait for its neighbour without a limit and without giving up its loaded weights, and join again by itself after a lost link. An answer that was being computed fails at once. *Test:* `tests/test_service_mac_stage.py::test_stages_join_in_any_order_and_after_a_loss`
- **S13.14** The chain MUST count as healthy only when all three run the same program, model and split. A stage of another version is named and gets no question. *Test:* `tests/test_service_mac_stage.py::test_one_other_version_keeps_the_chain_unhealthy`
- **S13.15** When the chain gives no answer, a session goes on and says so in one sentence, as today. *Test:* `tests/test_service_mac_stage.py::test_a_silent_chain_never_stops_a_session`
- **S13.16** The supervisor MUST announce the Mac while it holds a stage, so that the others find it after a restart. Today `mac_announcement.py` does so as the person and ends with a restart. *Test:* `ragon-rs/supervisor/src/stage_child.rs::a_stage_is_announced_after_a_boot`

### 13.4 Setup: one command on each Mac and a short code

`ragon-admin advisor setup --machines A B C`, on the last stage's Mac first [A11]. Each run asks for the administrator password once and needs no Remote Login on any Mac.

1. On C, setup checks memory, disk, versions and signing sums, gets the weights of its stage (S12), switches the role, and shows a code.
2. On B, setup finds C by its announcement, asks for the code that C shows, and the services of B and C pair. Then it measures the link, starts its stage and shows a code of its own.
3. On A, setup does the same with B. It ends with exit 0 only when the whole chain has answered one short question.

A stage knows only its neighbours, so two codes are enough.

- **S13.20** The code MUST have 8 digits, be made by the system's random source, end after 10 minutes, after 3 wrong tries or after one use, and be shown only on the terminal of the Mac that made it: never in a log, a list of processes or an announcement. *Test:* `tests/test_service_pairing_code.py::test_the_code_ends_after_time_tries_or_use`
- **S13.21** The code MUST be used in a password-authenticated key exchange with key confirmation (SPAKE2, RFC 9382, sections 3 and 4 [D21]; the RFC is informational and not an IETF standard) that covers both sides' long-term public keys. So somebody who listens cannot try codes afterwards, and somebody in the middle gets one try for each code. The code is never sent. *Test:* `tests/test_service_pairing_code.py::test_a_middle_machine_gets_one_try_and_learns_nothing`
- **S13.22** Each side MUST then pin the other's Ed25519 key in `STATE/keys/`, readable by the service account only [A9]. From then on every connection is TLS 1.3 with both sides' keys checked [C4]. *Test:* `tests/test_service_pairing_code.py::test_only_the_service_account_reads_the_link_keys`
- **S13.23** A setup that fails or is cut off MUST leave the Mac as it was: role, keys and the model server. Finished weight files stay. *Test:* `tests/test_service_mac_stage.py::test_a_cut_setup_puts_role_keys_and_server_back`
- **S13.24** `ragon-admin advisor remove` MUST delete the role and the link keys and start the model server again; `--purge` also deletes the stage's weights. A Mac whose neighbour was removed says so in status. The comparison of section 8 proves that nothing else is left. *Test:* `tests/test_service_mac_stage.py::test_remove_leaves_the_mac_as_before`
- **S13.25** Setup MUST find an earlier setup in a home, with or without the relay, and take it over: weights by section 12, new keys, and the relay's job and files removed. *Test:* `tests/test_service_mac_stage.py::test_an_earlier_setup_is_taken_over_and_its_relay_removed`
- **S13.26** Two setups at once MUST take turns, and a second one says which runs. *Test:* `tests/test_service_mac_stage.py::test_two_setups_take_turns`

Pairing by code is the same mechanism as in section 5; where section 5 gives a value, it is the one of S13.20 to S13.22, set once. The advisor is its first user, so step E2 builds it once for both.

### 13.5 The link: chosen by measurement, measured again at every start

- **S13.30** Setup MUST measure every way to the neighbour (Thunderbolt, cable, Wi-Fi) with the stage's own TLS connection, and take the fastest that reaches 300 Mbit/s (`MIN_MBIT_S`). One address may take 10 s, none is begun after 120 s, a round ends within 145 s: today's limits. When none passes, setup changes nothing and lists what it measured. *Test:* `tests/test_service_link_choice.py::test_the_fastest_way_that_passes_is_taken`
- **S13.31** The choice is fixed at setup [A12]. What is kept MUST be the neighbour's node id, the kind of the way and its measured speed, never an address [B6]. The addresses are asked for anew at each start. *Test:* `tests/test_service_link_choice.py::test_no_address_is_kept`
- **S13.32** Each start MUST measure the fixed way again. When it is gone, below 300 Mbit/s or below half of its speed at setup, the other ways are measured and the fastest that passes is taken for this run. *Test:* `tests/test_service_link_choice.py::test_a_slow_fixed_way_is_replaced_for_this_run`
- **S13.33** Status MUST then say so in one line, for example "Link to B: Wi-Fi (fall-back; set up on Thunderbolt)", until a start finds the fixed way again. *Test:* `tests/test_service_link_choice.py::test_a_fall_back_is_said_in_status`
- **S13.34** No measurement may run while an answer is computed. *Test:* `tests/test_service_link_choice.py::test_no_measurement_during_an_answer`
- **S13.35** When no way passes, the stage MUST keep its weights, measure again with a growing wait, and be `waiting`. *Test:* `tests/test_service_link_choice.py::test_no_way_keeps_the_stage_waiting`

"Half of its speed" is a choice, not a measurement.

### 13.6 Status over the stage link

- **S13.40** Status between the Macs MUST go over the stage link, with the pinned keys and no remote login [A10]. *Test:* `tests/test_service_stage_status.py::test_status_starts_no_ssh`
- **S13.41** A status question MUST NOT disturb an answer that is being computed. A stage that accepts a `HELLO` today drops the connection it has, which is why `stage_hello.py` sends one that has to be refused. So status gets a connection of its own with the frame kinds `STATUS_ASK` and `STATUS`, answered from a snapshot by a thread that does no computing. *Test:* `tests/test_service_stage_status.py::test_a_question_in_the_middle_of_an_answer_changes_no_token`
- **S13.42** The question passes down the chain: B answers for itself and asks C. Each step has a deadline of 2 s and the whole of 5 s [C7]. A step without an answer makes that stage "not reachable", never "healthy". *Test:* `tests/test_service_stage_status.py::test_a_silent_stage_is_not_reachable_within_the_deadline`
- **S13.43** The answer MUST hold only: stage number, node id, state, versions, manifest hash, split, start time, the way of the link with its speed, and free memory. No prompt, no token, no path and no account name. It is given while the stage still loads too, and a key that is not pinned gets nothing but "not ready". *Test:* `tests/test_service_stage_status.py::test_the_answer_has_exactly_the_agreed_fields`

### 13.7 The engine link on every platform

This is the data path of anything that is split over machines [C3]: the three Macs, the pairs of DGX Sparks and of Windows nodes.

- **S13.50** A frame MUST be a small FlatBuffers header and then the raw tensor bytes. The header holds: protocol version, kind, session, epoch, sequence, step, request id, deadline, and for each tensor its type, shape and byte count. FlatBuffers reads such a header without unpacking it [D22]. This replaces the fixed `GLMS` structure (`stage_hello.py`, `HEADER`). *Test:* `tests/test_service_engine_link.py::test_both_languages_read_the_same_recorded_frames`
- **S13.51** Before any field is used the header MUST pass its size limit (16 KiB) and the FlatBuffers verifier, and each byte count MUST equal shape times type and stay below the limit agreed at the start. Anything else ends the connection. *Test:* `tests/test_service_engine_link.py::test_a_wrong_header_ends_the_connection_before_any_use`
- **S13.52** Tensor bytes MUST be received straight into the buffer that the engine computes from, with no further copy by our code. TLS still reads every byte once to decrypt it; "zero-copy" [C3] means no parsing and no copy beside that. *Test:* `tests/test_service_engine_link.py::test_tensor_bytes_are_received_in_place`
- **S13.53** Several TLS connections MAY carry one link where a measurement at setup shows a gain. They have one epoch: when one is lost, the epoch ends. *Test:* `tests/test_service_engine_link.py::test_one_lost_stream_ends_the_epoch`
- **S13.54** Stages of different protocol versions MUST refuse each other by name and compute nothing. *Test:* `tests/test_service_engine_link.py::test_other_versions_are_refused_by_name`
- **S13.55** With the front port there, the link MUST enter by port 443, chosen by ALPN `ragon-engine/1` (ALPN lets several protocols share one port [D23]), and the door MUST hand the connection to the stage after it has checked the pinned key. Port 7611 and the second advisor port 18930 are then closed. *Test:* `tests/test_service_engine_link.py::test_the_link_enters_by_the_front_port_only`
- **S13.56** A question has a deadline and can be cancelled; a cancel reaches every stage. No step of an answer is ever repeated by itself; a whole question may be, with the same request id [C7]. *Test:* `tests/test_service_engine_link.py::test_a_cancel_reaches_every_stage`

### 13.8 RDMA for a pair of DGX Sparks

Built now, not after a comparison with TCP [C8]; the user is the parallel advisor (#5117). Each QSFP port of a DGX Spark appears as two Ethernet interfaces, each with its RoCE device [D24].

- **S13.60** The two ends MUST agree on RDMA over the TLS connection of S13.55: queue numbers, memory keys and the port at each end. RDMA opens no TCP or UDP socket of ours. RoCE v2 frames are UDP packets to port 4791, and the card treats traffic to that port as RoCE [D32], so the gate of one port names it as it names the announcement, and only on the cable. *Test:* `tests/test_service_rdma.py::test_rdma_opens_no_listening_socket`
- **S13.61** We take RDMA frames as neither encrypted nor signed (**guess**: NVIDIA's RoCE page [D32] names no protection; step E11 looks at the cable's frames). So RDMA MUST be used only on a cable that joins the two boxes directly, with an address of that link alone, and never through a switch. When setup cannot show that, the link stays on TLS. *Test:* `tests/test_service_rdma.py::test_without_a_direct_cable_the_link_stays_on_tls`
- **S13.62** Setup and status MUST say it in one line: "Direct cable: fast, not encrypted." The sentence "The link between them is always encrypted" in advisor.md changes with it. Question Q2. *Test:* `tests/test_service_rdma.py::test_setup_and_status_say_that_the_cable_is_not_encrypted`
- **S13.63** Only the buffers of the link MUST be opened to the other box, each with a key that ends with the epoch. *Test:* `tests/test_service_rdma.py::test_only_the_link_buffers_are_registered`
- **S13.64** The stage MUST get the card without root: the unit gives the account access to the RDMA devices and the right to lock the buffers in memory (`LimitMEMLOCK=` [D25]), and nothing more. The kernel's documentation says that this interface should be safe for ordinary processes, that a udev rule may give the devices a group, and that the memory an ordinary process pins is held to `RLIMIT_MEMLOCK` [D31]. The locked amount is a line of the ledger. *Test:* `tests/test_service_rdma.py::test_the_account_gets_the_card_and_a_bounded_lock_only`
- **S13.65** When the cable is missing, slow or pulled, the running answer fails, the pair goes on over TLS as the sequential advisor, and status gives the reason (#5117). *Test:* `tests/test_service_rdma.py::test_a_pulled_cable_falls_back_with_the_reason`

RDMA works between two cabled DGX Sparks, with far less throughput than the port allows; the cause was not the cable [M5]. That is open and belongs to step E11.

## 14. Rows for section 14, from the engine

For the node writer to join with the other rows.

| Existing text, file | New text |
|---|---|
| "`check_host_safety()` before a load and the PSI watchdog during it, when touching `start_server()`" (AGENTS.md, Host safety) | The same two layers, held by the supervisor for every child on every system (S11.10) |
| The kill paths root's `cgroup.kill`, Docker's socket, the `docker` command (`docs/dev/host-safety.md`) | The held process descriptor first, then the part unit's stop (S11.13) |
| "`server start` stops the code index's scopes before its pre-flight" (`docs/dev/host-safety.md`) | The indexers pause by themselves on `memory.json` (S11.7) |
| "The engine listens on every interface" (`docs/dev/node.md`, the Mac node) | Loopback only; the door answers the network (S10.3) |
| "Automatic login (owner's decision, 2026-12-04)" (`DREAMFERENCE_MAC_NODE.md` §4.2) | No sign-in is needed and setup sets none [A3]; an existing setting stays. In force once E1 has passed (Q1) |
| "it reaches the others through a small job of root, `ai.dreamference.advisor-link`" (`docs/dev/advisor.md`, on the unlanded branch) | Never lands; the stage is a child of the service (13.1) |
| "Stage 0 asks the two others for their records over the pairing's ssh" (`docs/dev/advisor.md`, same branch) | Over the stage link (S13.40) |
| The fixed `GLMS` header of the stage link (`stage_hello.py`, `HEADER`) | A FlatBuffers header, then the raw bytes (S13.50); from step E8 on |
| "The link between them is always encrypted" (`docs/dev/advisor.md`) | Always, except on a direct cable between two DGX Sparks (S13.61, Q2) |
| "The service starts only when you start it, also after a restart" (`docs/dev/advisor.md`, two Windows nodes) | The stage is a child of `ragon-node` and starts at boot (S13.12). `RagonAdvisor`, its account and its firewall rule for port 7611 go |
| Half 0's second port 18930 (`docs/dev/advisor.md`) | The front port (S13.55) |
| Weights in the person's Hugging Face cache (`DREAMFERENCE_DOCKER.md` §2) | `STATE/models`, moved once (section 12) |

## 15. Threats and failure cases, from the engine

| Case | Answer |
|---|---|
| Somebody takes over the engine process and wants root on Linux | No Docker group, a fixed unit, names only: S10.10 to S10.14 |
| The service account asks the launcher for another image or mount | S10.12, S10.15 |
| An update reloads systemd and the running container loses its GPU | S10.16 |
| A load would freeze the whole machine | S11.2, S11.10 to S11.14 |
| Two parts start at once and count the same free memory | S11.4 |
| The engine is killed and loaded again for ever | S10.6 |
| The watch kills a stranger's process | S11.12, S11.13 |
| A person's index fills the memory during a load | S11.7; if it does not yield, the watch of S11.12 |
| A person swaps a weight file for a link, or writes into it during the move | S12.10 to S12.12 |
| Power fails during the move | S12.13, S12.14 |
| A paired node sends changed weights | S12.20, S12.21 |
| The new service does not answer after the move | The last paragraph of 12.2, and S12.17 |
| Somebody on the network guesses or listens to a pairing code | S13.20, S13.21 |
| A strange machine announces itself as the next Mac | It has no pinned key: S13.22 |
| The cable is out after a restart | S13.32, S13.33 |
| Another account of the machine asks the engine directly, past the door | S10.9 |
| A Mac is off, or has another version after an update | S13.13 to S13.15 |
| A later macOS takes the local network from boot jobs | S13.2, S13.3: said, never worked around |
| A status question ends an answer | S13.41 |
| A paired but taken-over stage sends a false header | S13.51 |
| Somebody taps the RDMA link | S13.61: possible only on the direct cable; Q2 |
| Somebody reads prompts on the stage link | TLS with both keys, S13.22. A stage itself sees what it computes: the owner of the three Macs is one party |

## 16. The work, from the engine

In every step the failing tests come first, from the other model family; then the code; then one run script that sets up its own case and ends with `RUN-RESULT`. "Test" names the first one that has to be red.

| Step | Work | Issue | Release | Test | Proof on a real machine |
|---|---|---|---|---|---|
| E1 | What 13.2 and 10.4 leave open, above all the released stage program as a boot job with a long stream, and a long prompt with nobody signed in | #5437 | 0.9.12 or 0.9.13 | S13.3 | Two Macs, one on macOS 27.3.1 and one without automatic sign-in: at least 17 connections for each state, one of them with nobody signed in for ten minutes |
| E2 | The role, the stage as a child, pairing by code, the choice of the link | #5437; code shared with #5444 | 0.9.12 if proven in time, else 0.9.13 | S13.10, S13.21 | Three Macs with Remote Login off are set up by three commands; after a restart of all three, nobody signed in, the chain answers |
| E3 | Status over the stage link; removal | #5437 | as E2 | S13.41 | Status during an answer: the same tokens. After `remove`, the comparison of section 8 is empty |
| E4 | The ledger, the watch and the order at boot | #5441 | 0.9.13 | S11.2 | One of each system: a load past the budget is refused, a forced shortage ends the engine only |
| E5 | The weights folder and the move | #5441 | 0.9.13 | S12.10 | A Linux node of the last release: moved, cut in the middle, gone on, moved back; no byte of weights downloaded |
| E6 | Mac and Windows engines on loopback, under the ledger | #5441, #5451 | 0.9.13 | S10.3 | One of each: a client gets its answer through the door only |
| E7 | The Linux container under `ragon` | #5441 | 0.9.13 | S10.12 | A DGX Spark and an AMD node: it serves, the trip kills it, a `daemon-reload` does not hurt it |
| E8 | The FlatBuffers frame | needs an issue | 0.9.13 | S13.51 | Three Macs and one pair: the recorded answers come out the same |
| E9 | The start with nobody signed in | #5441, #5451 | 0.9.13 | S11.20 | Each of the three systems restarted at the login screen; a client on another machine asks |
| E10 | The engine link through the front port | needs an issue; after the front port, #5439 | 0.9.14 | S13.55 | Three Macs: port 7611 is closed and the chain answers |
| E11 | RDMA for two DGX Sparks | #5117 | 0.9.13 | S13.61 | The cabled pair: it answers, the cable is pulled, it goes on over TLS |
| E12 | Weights from node to node in chunks | #5444 | 0.9.14 | S12.21 | Two nodes, cut in the middle, over cable and Wi-Fi |

**What the issues lack.** The frame (E8) and the entry by the front port (E10) have no issue of their own. E11 needs the link of 13.7; until E10 it runs over port 7611. The gate #5440 ("one port") needs E10.

## 17. Open questions, from the engine

Each has a default that holds until the owner answers.

1. **Q1. A long prompt on a Mac where nobody is signed in.** If E1 shows that macOS ends it, what then? *Default:* the service still starts at boot and serves; status and setup say that long prompts need a signed-in person; Ragon sets no automatic login by itself; the finding comes back to the owner with the numbers. This default would replace the owner's decision of 2026-12-04, which has setup turn automatic login on; that decision stands until E1 has passed or the owner has answered.
2. **Q2. The direct cable between two DGX Sparks is not encrypted with RDMA.** *Default:* allowed on a direct cable only, said in setup and status, with one setting that keeps TLS there. The choice between nodes is mutual TLS [C4], so this is an exception that the owner should confirm.
3. **Q3. Links in the home for moved weights (S12.16).** They keep the person's other programs working, but leave something of the service in a home until uninstall. *Default:* leave them.
4. **Q4. The hand-over of the engine link at the front port.** If E10 shows that it costs speed, may the stage have a port of its own? *Default:* no. One port is the gate for 1.0 [B20]; the hand-over is repaired instead.
5. **Q5. Is the Mac stage a child of the one service, or a system service of its own?** A1 reads "the STAGE itself is the system service"; B2 has one supervisor with the parts as its children. *Default:* a child. One service per machine is also the gate for 1.0 [B20], and a program that the system job starts reached the other Mac as well as the job itself [M4].

## Sources of the engine sections

Makers' documents, read on 2026-12-29:

- **D1** Microsoft, JOBOBJECT_BASIC_LIMIT_INFORMATION, `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`: <https://learn.microsoft.com/en-us/windows/win32/api/winnt/ns-winnt-jobobject_basic_limit_information>
- **D2** Docker, Linux post-installation steps: <https://docs.docker.com/engine/install/linux-postinstall/>
- **D3** Docker, Engine security, "Docker daemon attack surface": <https://docs.docker.com/engine/security/>
- **D4** systemd, org.freedesktop.systemd1, the section on polkit: <https://www.freedesktop.org/software/systemd/man/latest/org.freedesktop.systemd1.html>
- **D5** NVIDIA Container Toolkit, Troubleshooting, "Containers losing access to GPUs": <https://docs.nvidia.com/datacenter/cloud-native/container-toolkit/latest/troubleshooting.html>
- **D6** Docker, dockerd, "Default cgroup parent": <https://docs.docker.com/reference/cli/dockerd/>
- **D7** Microsoft, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, `JobMemoryLimit`: <https://learn.microsoft.com/en-us/windows/win32/api/winnt/ns-winnt-jobobject_extended_limit_information>
- **D8** Apple, launchd.plist(5), read in a third party's copy of the manual pages: <https://keith.github.io/xcode-man-pages/launchd.plist.5.html>
- **D9** Linux kernel, Pressure Stall Information: <https://docs.kernel.org/accounting/psi.html>
- **D10** systemd.resource-control: <https://www.freedesktop.org/software/systemd/man/latest/systemd.resource-control.html>
- **D11** Apple, `DISPATCH_SOURCE_TYPE_MEMORYPRESSURE`: <https://developer.apple.com/documentation/dispatch/dispatch_source_type_memorypressure>
- **D12** Linux, pid_namespaces(7): <https://man7.org/linux/man-pages/man7/pid_namespaces.7.html>
- **D13** Linux, pidfd_send_signal(2): <https://man7.org/linux/man-pages/man2/pidfd_send_signal.2.html>
- **D14** Linux kernel, Control Group v2, `cgroup.kill`: <https://docs.kernel.org/admin-guide/cgroup-v2.html>
- **D15** Microsoft, Automatically Starting Services: <https://learn.microsoft.com/en-us/windows/win32/services/automatically-starting-services>
- **D16** systemd.unit, `RequiresMountsFor=` and `BindsTo=`: <https://www.freedesktop.org/software/systemd/man/latest/systemd.unit.html>
- **D17** Apple, fdesetup(8), the same third party's copy: <https://keith.github.io/xcode-man-pages/fdesetup.8.html>
- **D18** Linux, ioctl_ficlone(2): <https://man7.org/linux/man-pages/man2/ioctl_ficlonerange.2.html>
- **D19** Apple, clonefile(2), the same third party's copy: <https://keith.github.io/xcode-man-pages/clonefile.2.html>
- **D20** Apple, TN3179, Understanding local network privacy: <https://developer.apple.com/documentation/technotes/tn3179-understanding-local-network-privacy>
- **D21** IRTF, RFC 9382, SPAKE2: <https://www.rfc-editor.org/rfc/rfc9382>
- **D22** FlatBuffers: <https://flatbuffers.dev/>
- **D23** IETF, RFC 7301, ALPN: <https://www.rfc-editor.org/rfc/rfc7301>
- **D24** NVIDIA, DGX Spark User Guide, ConnectX-7 Networking: <https://docs.nvidia.com/dgx/dgx-spark/spark-clustering.html>
- **D25** systemd.exec(5), `OOMScoreAdjust=` and `LimitMEMLOCK=`: <https://www.freedesktop.org/software/systemd/man/latest/systemd.exec.html>
- **D26** to **D29** belong to the node sections.
- **D30** Microsoft, Nested Jobs: <https://learn.microsoft.com/en-us/windows/win32/procthread/nested-jobs>
- **D31** Linux kernel, Userspace verbs access: <https://docs.kernel.org/infiniband/user_verbs.html>
- **D32** NVIDIA, RDMA over Converged Ethernet (RoCE): <https://docs.nvidia.com/networking/display/mlnxofedv590560/rdma+over+converged+ethernet+(roce)>

Measurements, named by their reports in the coordinator's folder:

- **M1** The boot job on the GPU with nobody signed in (macOS 27.2, 2026-11-20): `b-mac-probe-metal-daemon.md` and DECISIONS.md, 2026-11-20 13:00 UTC.
- **M2** Power cuts with nobody signed in, a Mac and an AMD Windows node (2026-12-17): DECISIONS.md, 2026-12-17 08:55Z and 09:06Z. The Windows node had to be switched on by hand first.
- **M3** Long runs ended at the sign-in window: `mac-node-autologin.md` and `rel10-m2-owed.md`; the text is in MAC_NODE §4.2.
- **M4** A stage without root: `rel12-eng-mac3-noroot-1.md`, 2026-12-29.
- **M5** RDMA between two cabled DGX Sparks: DECISIONS.md, 2026-12-28 02:34Z and 03:19Z.
- **M6** The first counts on macOS 27.3.1: `rel12-eng-mac3-inst-1.md`, 2026-12-29 13:28Z.
