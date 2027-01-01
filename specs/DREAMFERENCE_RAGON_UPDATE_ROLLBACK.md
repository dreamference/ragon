# Update rollback: back to the previous version

**Status.** 0.9.12 proposal, tracker #215 (parent #59). The transaction and the set-up are built as a library, `ragon-rs/update-rollback`. Its program `ragon-rescue` is real, and is in the client of every system; so are the guards of the Mac's launchd services, of the services of Windows, of the systemd services of Linux, of `ragon` itself, of a typed `ragon-admin`, of `ragon-search`, `ragon-fetch` and `ragon-code`, and of the desktop app, the boot job and the fence on every system. `ragon update` and `ragon update --rollback` read the record with it. `ragon update` also goes through the record. On a Mac and on Windows both work with the services and the data of the machine, and so does `ragon-rescue` when no `ragon` starts. On Linux both still refuse, because the services there cannot be stopped and started yet; a container of Ragon there that Docker starts by itself refuses both, and the set-up gives its start to a service that asks the record, which also puts the containers of a version that comes back in place (§7). The desktop app is not updated through the record: it stays at its version. No record is created unless the switch is on and the set-up command was run. On a Mac and on Windows that command sets up an installation whose programs are all of one release, and refuses a mixture (§7). On Linux it still refuses, and names the part that is missing. It is unproven until #219. **Not frozen:** the design note on #59 was rejected four times, and this spec is written from its revision 4. Of the three findings of the last review, §8 has designs for R1 and R3; R3 is accepted. The first forms of R1 were rejected, and the one here waits for its review. R2 is open. Each blocks the parts it names. The owner points in §9 are open too; each has a recommended default. The switch stays off until #219 passes and the owner approves.

A rollback returns an installation to the version it ran before the last update, without a network. It covers Spark, Mac, Windows and AMD Linux.

## 1. Command and switch

For 0.9.13 the commands below apply to script installs. For installs owned by
a package manager, see [the packaging update rules](DREAMFERENCE_PACKAGING.md#12-install-update-and-remove).
The launcher refuses both self-update and self-rollback before downloads or
writes, and names the manager's command.

| Command | What it does |
|---|---|
| `ragon update --rollback` | shows the plan, asks, then goes back one version |
| `ragon update --rollback --yes` | the same without the question. Without a terminal and without `--yes` it refuses |
| `ragon update --rollback --check [--json]` | changes nothing. Prints both versions, what stops, whether the model would load, whether administrator rights are needed, or why a rollback is not possible |
| `ragon update --set-up-rollback` | sets rollback up on this machine (§7). Says that it is unproven until #219, names what it does, and asks. Only a person at a terminal can answer; there is no `--yes`. No update, installer or service runs it |
| `ragon-rescue --rollback` | the same rollback when `ragon` itself no longer starts. Needs no launcher, Python or web service. Its fixed path is printed after every update. Where several users have a client alone, `--user=<id>` names one |
| `ragon-rescue --resume` | finishes or reverses an interrupted update or rollback |
| `ragon-rescue --release` | removes a fleet reservation at the node, when the primary is lost |

**Switch:** `[features] update_rollback`, off by default. It counts only as `true` in the user's own `config.toml`, a plain file of at most 1 MiB; a link in that place is off. While it has never been on, updates work as today, including the legacy Linux Admin backup and the automatic return of a failed Mac or Windows node update. No previous generation is kept, and `--rollback` is refused with one clear line. See §5 for the Admin action. One thing applies even when off: every updater and installer from 0.9.12 on takes the shared update lock and stops if an update or rollback is unfinished. `ragon update` does so before its first download. On a machine that is set up it goes through the record (§7, "An update through the record"); new sidecar models for a Windows node go into the new generation, and the previous one keeps its own. Where nobody has made the folder of the record, there is no lock to take; a user who may not open the lock goes on if there is no record.

**Turned off after it was on:** the generations and entries stay, and updates still go through the record of §7. The older generation is deleted after each commit, and `--rollback` is refused. The legacy Admin backup and restore remain retired (§5).

**One step back only.** After a rollback there is no previous version left, so a second rollback is refused until the next update commits.

## 2. What exists today

| Install | Kept by an update today | Way back today |
|---|---|---|
| Linux, Admin update | copies of `ragon`, its sibling programs and the existing `VERSION` file, suffix `.rollback` (`dreamference/admin/update_power_actions.py`) | Admin action `update.rollback` copies them back, and so does the accounts service's next start, or the next update, after an update that was cut off (RQ-30.2 of the Admin mode spec). It restores programs and the stashed `VERSION` file only. It leaves services running and reports that they still need a restart when they run the newer release |
| Linux, `ragon update` | nothing | none |
| Mac node | `bin/ragon.previous` and the previous `engine-<version>` folder (`ragon-rs/src/mac_node_update.rs`) | automatic when the new version is not healthy; no command afterwards |
| Windows node | the `previous` tree (`ragon-rs/src/node_update.rs`) | automatic when the new version is not healthy; no command afterwards |
| Windows client | the replaced program as `<name>.old`, deleted at the next start | none |
| Desktop app, any | nothing after the swap | none |

## 3. What is kept, and where

Each version lives in its own **generation folder**, built at its final path from the signed release, sealed, and never changed again. Everything is started through an **entry**, which reads one record and starts the program of the right generation, or refuses. An update or a rollback changes the record, not the programs.

**The old well-known paths are never written again.** They keep the version that was installed when rollback was set up, closed to writers. Each of its programs, the desktop app included, reads the record first and starts the same program of the installed generation in its place, so a link, an icon or a script that names an old path starts the right version. That is possible because this version is 0.9.12 or later (point 6). It costs the space of one more version.

The note names no folders. **Proposed here,** all owned by root or Administrators and unknown to 0.9.11:

| | Generations | Record, lock and saved copies |
|---|---|---|
| Spark, AMD Linux | `/usr/local/lib/ragon-generations/<generation>/` | `/var/lib/ragon-update/` |
| Mac | `/usr/local/lib/ragon-generations/<generation>/` | `/Library/Application Support/Ragon Update/` |
| Windows | `%ProgramFiles%\Ragon-Generations\<generation>\` | `%ProgramData%\Ragon-Update\` |

A client-only install uses a subfolder per user id in both places.

**Kept files per platform.** The generation carries a manifest with the hash, owner and mode of every file.

| Platform | In the generation folder | Kept outside it |
|---|---|---|
| Spark | every program `ragon update` installs beside `ragon` (today in `~/.local/share/dreamference/ragon`), plugin mirror, Python environment (today `~/.local/share/dreamference/venv`), Signal bridge program, desktop app if installed | engine and sidecar images, by image ID with a local tag per generation, so the "unused images" clean-up leaves them. Model and drafter revisions in the model cache. Java and signal-cli in their versioned folders under `/opt/ragon` |
| AMD Linux | as Spark, built for x86-64 | as Spark, with this platform's engine image |
| Mac | client programs, plugin mirror, `Ragon.app`; on a node also its `ragon` and the engine folder with its sidecars (today under `/usr/local/lib/ragon`) | model revisions in the model store |
| Windows | client programs with both sandbox helpers (today `%LOCALAPPDATA%\Programs\Ragon\bin`), plugin mirror, desktop app; on a node also the tree of `current` (today `%ProgramFiles%\Ragon`) with its sidecars and the models that its sidecars name (`sidecar-models`) | the large models in the model store |

**Launch record.** Each generation also keeps, for the model server and every container it starts, the local image ID, the model and drafter snapshot folders with their revisions, and the arguments. A start after a rollback uses this record: `docker run --pull=never`, snapshot folders instead of repository names, and `HF_HUB_OFFLINE=1` inside the container. Anything missing is an error that names it, never a download.

**Files changed outside the generations.** Before a change, a copy is saved and flushed, and going back restores it: Night Shift files, the four runtime fields of each Signal `bridge.json` (program, version, arguments, environment), definitions of services that are new in the target, and the app's Linux sandbox profile. The firewall rules of Windows need no copy: each generation has its own (§7). If a restore fails, nothing starts and an alert is sent.

**When a previous version exists.** Only after an update that was committed with the switch on. A fresh install has none. The generation before `previous` is deleted after each commit.

## 4. Disk-space guard

- **Before an update touches any file,** each volume it writes to must have free: the unpacked size of the new generation, plus the saved copies of §3, plus 2 GB. The versions already kept are not counted as free space, and the guard never deletes `previous` to make room.
- The 2 GB are preallocated, so that a full disk cannot stop the record or a restore from being written. They are released at the end.
- **Not enough room:** the update stops, nothing has changed, and the message names the volume, the space needed and the space free.
- **Turning the switch on** builds one generation beside the live files and passes the same guard.
- **A rollback** builds no generation. It needs room only for the saved copies and the preallocated part.
- The size of a generation is not measured yet. The note estimates about 6 GB on a Linux node; #216 measures it.

## 5. Confirm step

**Command line.** The question names the installed and the previous version, the services that stop, whether the model will load, and that data stays as it is. The default answer is no.

**Admin.** The receiving node chooses the behavior of `update.rollback` from its own switch and adoption state, including requests forwarded by a peer. An unfinished transaction or incomplete adoption blocks the legacy restore under the shared update lock.

| Node state | Button and backups | Result for an authorized old nodes-only request (including omitted `nodes`) |
|---|---|---|
| Off, never adopted | Keep the existing Linux Admin action and stash. Existing `.rollback` files and their record remain usable by the legacy action under its existing checks. | Programs and the stashed `VERSION` file restored, with any outstanding service restart reported. Returns `unavailable` if no backup exists. |
| On, adopted | Show the generation rollback button only when a previous generation is kept. Stop writing the legacy stash at adoption. Leave existing backups on disk as inert files, with no restore or promotion to a generation slot. | 428 `confirmation_required`; no legacy restore. |
| Off, previously adopted | Hide the button. Keep existing legacy backups inert; do not create new ones. | 409 `rollback_disabled`; no legacy restore, even with confirmation. |

- The generation rollback confirmation lists each node with both versions, the order, what stops, and the sentence "Your data and accounts are not rolled back". Cancel does nothing.
- Confirmation is bound to the target node identities, both generations on each node and to the node order. The receiving node checks the confirmation under the lock it uses to read the current generations, before admitting the operation. Missing confirmation returns 428 `confirmation_required`. Stale confirmation returns 409 `stale_confirmation` if either generation, the targets or their order differs. Both refusals leave the node unchanged. A valid confirmation cannot supply a missing previous generation.
- The receiving node checks that the confirming administrator currently has permission to update it. Otherwise it returns 403. Where administrator rights on the machine are needed: owner point 4.

**Fleet.** The runner is `ragon-rescue` on the primary. The order is the reverse of the recorded update. All nodes are reserved before the first one changes. Each node operation has one ID, sent on every attempt, and its result is part of the node's commit. At each dispatch, including on resume after reservation, the receiving node revalidates the currently paired peer and the confirming administrator's current permission before admitting the operation. A reservation or past preflight grants no continuing authority. A failed check, running job, lost node or revoked pairing or permission stops the rollout at that node: the nodes before it stay on the older version, and the page lists both groups. Late reservations are open: §8, R2.

**Watchdog.** It has no person to ask. The rules of [the watchdog spec](DREAMFERENCE_PRIMARY_WATCHDOG.md) W6 stand in for the confirmation. `ragon-rescue` runs its rollback too, and refuses it under the update lock unless all of this holds:

- the installed version is the update that the watchdog names, and its services fail their checks now
- the time since its activation is known (§7: the same boot, on a clock that nobody can set), and is at most 30 minutes
- no automatic rollback of this update was tried before
- neither version would load the model (owner point 5)
- everything that a person's rollback needs: the switch, the shared lock, a sealed `previous`, room, guards

Every other case changes nothing and alerts. How the deadline is kept: §7, "The watchdog's deadline (R3)".

## 6. What is never rolled back

- **Accounts and data:** account store, threads, memories, projects, indexes, forge repositories, automations, monitoring history, messages.
- **Settings and pairing:** configuration files, node keys, tickets, Signal account, owner and links.
- **The watchdog's incident ledger.**
- **The system:** operating system packages, kernel, GPU drivers, firmware.

**Data the older version cannot read** refuses the rollback before anything changes (owner point 3). Each release ships a tested list of its stores and the formats it reads. Every live store is opened read-only and compared, before the question and again while services are held. An unknown store or format, or an unreadable file, also refuses.

Stores known today, **not a complete list; #216 completes it:** `accounts.db`, the agent's own databases (`state_5.sqlite`, `thread_history_1.sqlite`, `logs_2.sqlite`, `goals_1.sqlite`, `memories_1.sqlite`, `memories_v2_1.sqlite`, `queue_1.sqlite`), `monitor.sqlite`, `context.db`, the code and document indexes, image search's `db.sqlite`, `forgejo.db`, and the automation definitions. `accounts.db` has no schema number, so it is compared by a fingerprint of its tables.

Built so far, on a Mac (`ragon-rs/update-rollback/src/stores.rs`): the agent's databases, whose names carry their format, and by the number that SQLite keeps for its user the document indexes, image search and the node's monitoring history. `accounts.db` and `forgejo.db` are compared by a fingerprint of their tables, in the accounts one for each table, index and trigger. `table_forms.json` beside it lists the fingerprints that the version reads, those of older versions included. A version whose list lacks a table (0.9.12 and older list none) is not gone back to, and the refusal names the store. This holds for the way back that somebody asks for. An update that fails or is cut off goes back by itself without this comparison, also to 0.9.12. If two home folders hold different forms, the version has to read each of them. What is only in the write-ahead log counts, and nothing is written beside the store. An update is not refused for a store that the installed version does not list either. The code index is not compared, because it is made again from the code. Each release answers `ragon-rescue --stores` with its own list, and an update writes that answer into the new version's manifest.

## 7. The transaction

`ragon-rescue`, a small native program outside every generation, runs each update and rollback, whoever asked. The set-up copies it from the client to `<generations>/ragon-rescue` (Windows: `ragon-rescue.exe`), one for the machine, and the undo leaves it there. It has no user and no launcher, so the set-up also writes `place.json` beside the record: where the client, app and node are, whose they are, and which `config.toml` has the switch. It takes paths only from there. It reads that `config.toml` at every run, and takes nothing from it but on or off. It does nothing if anybody but an administrator could have written the record, `record-more.json`, `place.json` or its own folder. On Windows every user may create the state folder, so there such a folder, record or `place.json` counts as no set-up. If only `record-more.json` is not an administrator's, the machine is set up and what its record means is not known: every guarded start, update, rollback and uninstall is refused, on every system. In a Linux user namespace, such as a sandbox, root's files show the overflow owner; where `/` shows it, that owner counts as root. The boot job runs it once for all installations. Nobody reads the output of that job, so it keeps an old path that it found open in a file beside the record; `ragon-rescue --status` (`open`) and `ragon doctor` show it until a check finds everything closed. It holds one shared lock from the first check to the commit, together with `.install.lock`, the lock of today's updater. There is one record; each change is an atomic, flushed replacement, and what later versions added is beside it (see below). G is the installed generation, T the target.

| State | An entry starts | After an interruption |
|---|---|---|
| STABLE G | G | nothing to do |
| RESERVED G→T, for a fleet rollout | G | stays reserved. **Open: R2** |
| CLAIMED G→T | G | STABLE G. A watchdog attempt is spent, with an alert |
| HELD G→T | nothing; on the way back G, only from `ragon-rescue` | an update returns to G; a rollback starts again at HELD, once. A watchdog rollback in its first HELD is provisional and returns to G, with an alert (R3) |
| CHECKING G→T | only T, only from `ragon-rescue`, closed to work | as HELD |
| STABLE T, the commit | T, open to work | the clean-up is finished |
| ADOPTING G, once per machine | G, at the old paths | before the restart: the set-up is given up; after it: the last check of the set-up |
| KEPT G, the set-up failed: G is kept, not in use | what is at the old paths | after a restart the old paths are tried: LEAVING if they answer and no old writer can be left, KEPT for one more restart if one can, FALLBACK if they do not answer |
| FALLBACK G, the old paths do not start | G, the generation | G runs, with an alert. The old paths are tried again after a restart if their files have changed |
| LEAVING, the set-up is undone | what is at the old paths | the undo is repeated; at its end there is no record. Without the mark that G is being deleted, the old paths are tried again first |
| REPAIR, also an unreadable record | nothing | stays; alert |

**Boot recovery after adoption.** Before CLAIMED or any hold, `ragon-rescue` verifies that every service in the plan starts through its guarded entry, that each entry answers a test call, and that the boot recovery job is enabled and able to run. It also verifies that independently auto-started containers in scope have Docker restart policy `no` and start only through a guarded service using the launch record. Those start settings are established at adoption and stay in force through each transaction and its recovery. Any failed verification refuses the operation before the first hold.

A guarded entry takes its service lock before reading the durable record and keeps the lock while the service runs. Automatic and manual starts obey the same record on boot and after a crash. HELD, REPAIR and an absent or unreadable record on an adopted node refuse starts even when the recovery job fails to run. CHECKING admits only the target started by a live `ragon-rescue` holding the transaction lock, with admission to work closed. After a crash during a hold or check, the boot job recovers the record before normal starts are allowed. The R1 gate separately covers the adoption interval.

On a Mac the entry is a launchd definition that runs `ragon-rescue --start=<label> -- <its former command line>`. That program becomes the service, so the lock stays held until the service ends, and it replaces each old path in the command line with the same path in the installed generation. The set-up guards every definition in `/Library/LaunchDaemons` and `/Library/LaunchAgents` whose program is at an old path, and is refused if one names an old path in another way, in a script for example. The undo puts the original definitions back. `ragon` at an old path starts the installed `ragon` in its place.

On a Mac and on Windows an update and a rollback stop and start those services themselves, without the launcher. A job that runs or waits, an open client or desktop app, and a service that is switched off but still runs refuse both before anything stops. What was running is written down before it stops, and only that starts again. A service has stopped when launchd no longer knows it, or the service manager of Windows calls it stopped, and its lock is free. On Windows a service that had crashed counts as running and starts again, and the file that names the version under test is kept open against writers instead of locked. The version under test starts through the same guarded entries: `ragon-rescue`, or the `ragon` that runs the update, names it in a file whose lock it holds, and an entry that finds the record unfinished starts that version only while the lock is held. The version is healthy when its `ragon` starts, every service runs and stays, and the model server answers `ragon server status`. **Open:** the services are not closed to work during that check. The firewall of macOS knows a program by its path: where a person allowed `ragon-serve` there, it can ask again after an update or a rollback, because every version has a path of its own.

On Windows the entry is the command line of the service, with `ragon-rescue --start=<service> -- ` before it; nothing else of the service changes. No Windows program can become another one, so `ragon-rescue` starts the program of the installed generation as its child, holds the lock, and ends with it; if it is killed, Windows ends the child. The service manager accepts the child as the service, as it does under a debugger: it watches the child, stops it, and starts the service again when it dies. It writes a warning (7039) into the system log at each start. The set-up guards every service whose program is at an old path in any spelling, `C:\Ragon\bin` included, and is refused if one names an old path in another way or shares its program with other services. Only the account of the service may open its lock, and it may write there too: Windows lets others read a file that its opener may only read. A refused start leaves its reason in the application log, source `Ragon`. The firewall knows a program by its path, so each rule for a program at an old path gets a copy, `Ragon-Node-Kept-<generation>-<its name>`, for the same program of every kept generation. The set-up and an update make the copies while nothing is stopped, and stop there if the firewall does not take them; they go away with their generation. The rules themselves stay, so the undo has nothing to repair. A rule that `ragon server sidecar firewall` made for a generation is pointed at the installed one when its generation goes, and at the old path by the undo. `{models}/<name>` in the description of a sidecar is `sidecar-models/<name>` of its own generation where that exists, else the model store. **Open:** a sidecar that is new in a release has no rules until `ragon server sidecar firewall` runs; one that must be confined does not start before.

On Linux the unit is not changed. The set-up adds a drop-in, `<unit>.d/zz-ragon-rescue.conf`, that replaces only `ExecStart=`; systemd reads it after every other one, so a unit that Ragon writes again keeps its guard. It runs `ragon-rescue --start=<unit> -- <the command line of the unit>`, with `user.` before the name for the unit of an account. The units of `/etc/systemd/system`, `/usr/lib/systemd/system`, `/etc/systemd/user` and of the account of the installation count, with the drop-ins of others. Files in the account's home are read and written with the rights of that account. The set-up is refused, before any change, if a unit names an old path in any other way than as its program, an argument or a folder of its `PATH`: in a script, in another `Exec` line, in a second `ExecStart=`. The program and the `PATH` move to the installed generation. A script of the Python environment names its interpreter by the old path, in the copy too, so the guard starts it with the interpreter of the generation. The instances of a template, `ragon-admin-job@.service`, share one lock and hold it together. The undo takes the drop-in away. The node monitor still restarts a dead service that has this drop-in and no other.

**Setting rollback up (R1).** `ragon update --set-up-rollback` starts it. Before the question, and again before the first write, the machine must have every part that the set-up and its undo need; otherwise nothing is written, because a record that cannot be undone would stop every update. It only adds. No step, and no step of its undo, writes, moves or restores a file at an old path. An old updater that was already running can still do so until the restart, and the restart can end it halfway. Then the old paths hold no whole version, and G is the only one.

**The rule for G.** It has two halves, and they hold for every step below.

- **G is sealed only from one version.** Before the seal, every program in the finished copy must be of the version that is set up. The copy is checked, not the old paths, because those can change after every look. The old paths are compared as well, before the question, only so that a mixture is named before anything is written. If that cannot be shown, an updater may be halfway: the set-up refuses, says why, and takes its own steps back. No restart is asked for.
- **A sealed G is deleted only when no old writer can be left, and the old version has answered since.** No writer is left when this is a later boot than the one in the record, and the old paths are closed. The record names the present boot before the fence is set, so a closed path alone proves nothing. A boot whose name cannot be read is not a later one. G is never deleted on the word of a comparison: files that are the same now may be others a moment later.

1. Under both locks and after the space guard, write ADOPTING. It comes first, because a guard without a record starts nothing. It holds the name of the present boot.
2. Make every start ask the record: guarded service entries, the boot job, Docker restart policy `no`. While the record says ADOPTING they start the old paths, the same version as before. Whether a start is guarded already makes no difference to what runs. This comes before the copy, so that from the moment G is whole the boot job is there to start it.
3. Copy the installed version into generation G, check that the copy is of one version, give it its firewall rules, and seal it.
4. Fence the old paths, except the updater's lock file. A fence does not stop a writer that already runs, so nothing relies on it yet. Before the question, the set-up checks that the account and every file system allow it.
5. Store that the set-up is prepared, and in which boot, and ask for a restart. It ends every old writer; a new one meets the fence.
6. After the restart the boot job checks the fence, the guards, the seal of G and that the old paths still hold exactly the files of G, and that the services answer from the old paths; if they do not run yet, it starts them there. So the same files in G are known to start. One write then makes G STABLE. If anything differs, or the machine stopped before step 5 was stored, the set-up has failed. The boot job is one for the machine and runs `ragon-rescue --resume` as root or SYSTEM: the LaunchDaemon `ai.dreamference.ragon-rescue`, the task `Ragon-Rescue`, or `ragon-rescue.service` of systemd, before anybody signs in and any service of an account starts. The last installation that leaves removes it. A fast start-up of Windows is no restart here, because services of the old session live on in it; the task runs after one too, for an operation that a sign-out cut off.

**When the set-up fails.** A G that was never sealed, or that an undo was already allowed to delete, is deleted at once. Only the record shows that. It says `sealed` before the seal is written, and `removing` before the first file of G is deleted; both are on the disk before the next step. The files of G never show it: a file that is missing, added, changed or cannot be read now, the manifest too, may be whole again later. So without `removing` G stays until the old version has answered, also when an undo was cut off. A sealed G falls under the rule above, whatever the reason and whether or not anything has changed.

Until that rule permits it, G is KEPT: marked as kept and not in use, with the record, the guards, the fence and the boot job, so the way to start it stays. Before a restart nothing is tried, because what runs then was started before the files changed, and the writer may still be at work; only the fence is closed if it is open. After the restart `ragon-rescue --resume`, so the boot job, goes on:

1. It writes KEPT. If the services run from the old paths and answer, that is the proof. Otherwise it stops them and starts them from the old paths itself. If a job is running it changes nothing, alerts and tries again at the next start.
2. **They answer.** If no old writer can be left, the undo follows. If the paths were open, one may have been at work since the restart: the present boot is written into the record, then the fence is closed, and G stays for one more restart. Another try in the same boot finds that boot in the record and deletes nothing. If the fence cannot be closed, G stays, with an alert at every start, and updates are refused until it can; the check before the question is there so that this does not happen.
3. **They do not start or do not answer.** It checks G (seal, images, models, data), writes FALLBACK, starts G and alerts. FALLBACK is written before the start, so from then on a crash, a restart or a start by hand gives G too. If G cannot be used or does not answer either, nothing is deleted, and the alert says so.

**How one version is shown.** Nothing on the machine says of every program which version it is, so the release itself is the measure. `ragon update --set-up-rollback` fetches the release of its own version by its tag, with the signature and the checksums that an update checks. The client, the engine, the node, its sidecars and their models, and the plugin mirrors are compared with it by content: a file of the release that is missing or different refuses the set-up, and so does a program, a script or a linked folder that the release does not have. Other data that the release does not have is ignored. So is a plugin mirror that is not there, because the next update adds it; one that is there is compared, and refused if the signed checksums do not name it. A program that an updater replaced is left out (`.old`, `.previous`), but only in the folders where it leaves one: the client's, and the node's with its `bin`. A part of which the release says nothing at all is refused too, and so are signed checksums, or a signed list for this system, that name a file twice. The line names the first such file. The copy is compared by what is in it and not by what is still at the old paths, so a part that was copied and then moved away is compared too. Without the release, so also offline or on an air-gapped machine, there is no measure and the set-up refuses.

Where the app is, the installer's record beside the client says. Only a record or an app that is not there means that no app is installed. A record that cannot be read or does not name one app, and an app that cannot be looked at, refuse the set-up before its question.

The app has to carry the stamp of the same version; one without a stamp is refused. A stamp shows nothing alone: whoever changes the app can write it too. So the app is also compared with the release by content, like the client: a file that is missing, of another version or a program that the release does not have refuses, and so does any other file in the folders that the app reads its own files from. On a Mac the measure is the app in the disk image of the release for this version and this kind of Mac, which the signed checksums cover; the installer and the updater copy it out unchanged. Beside that, `codesign` checks the seal over all the files. The seal shows that the app is whole and not whose it is, because anybody can seal an app. On Windows the release carries a list of the files of the packaged app, `ragon-desktop-<version>-windows-<arch>.files`, written after they were signed and covered by the signed checksums. A list that names a file twice, or has a line that is no checksum and path, is refused. The uninstaller is the only one that the list cannot have, because the installer makes it, last of all; it has to be there. A release without the disk image or the list refuses the app. So does one whose list lacks a file that no app is without: the program, `ragon`, the stamp and, on a Mac, `Info.plist` and the seal.

**Not built yet:** the same check for the Python environment and the containers of Linux. The set-up refuses there anyway, for the guarded containers. #219 tests the whole on real machines.

FALLBACK is not STABLE, because the set-up did not finish: updates and rollbacks are refused with a line that says why, and every start alerts. The record has a digest of the old files that failed, so that a mixture is not started a second time. They are tried again only after a restart, and only if their files are others by then or those of G. **Open, for #216:** a way out through `ragon update`, which installs a whole new version beside G and starts it before G is given up.

**An update through the record** (`ragon update` on a machine that is set up). Under both locks it checks the installed generation, the room and the guards, all before the first download. Then it puts the release into a copy of the installed generation, `<generations>/.update`, whose unchanged files are hard links. That copy becomes generation T and goes through the steps below. The size of T is not known before the download, so the room asked for first is twice the installed generation, plus 2 GB; the exact size is checked again before the copy is sealed. The Python environment, the desktop app, the engine image and the large models stay those of G, because `ragon update` changes none of them there; the models of a Windows node's sidecars change with the copy. On a Mac node the engine and the daemon's `ragon` are part of the copy and change with it; nothing in the old folder does. The new version says itself, with `ragon-rescue --stores` of the release, which stores and formats it reads (§6); a release that does not answer is not installed. A failed download or check leaves G and removes the copy. The services start the scripts of that copy with its own interpreter. An update ends with the path of `ragon-rescue`, whatever its result. **Open:** the desktop app in the copy, so that it is updated too, and a sidecar service that is new in a release: nobody defines it.

Some programs are started by a person and not by a service: `ragon-admin`, whose link on `PATH` names the old path, the desktop app, whose icon and link do, and `ragon-search`, `ragon-fetch` and `ragon-code`. `ragon-admin` and the app ask `ragon-rescue --which -- <its own path>` before anything else. The answer is the command line of the installed version, or one line that says why nothing may start; it changes nothing and takes no lock. An installation whose undo ends while it is asked is as one without a record; `--resume` treats it the same way. `ragon-admin` becomes that program. The desktop app starts it with its own arguments and ends; the new process keeps the AppArmor profile of the old path, which allows its sandbox. A Mac sends a `ragon://` link as an event and not as an argument, so the app there waits for it and passes it on. The three commands read the same answer themselves, before their own arguments, and become that program; on Windows, where no program can, they wait for it and end with its exit code. Without the set-up nothing is asked. On Windows every user may create the state folder, so there a record that a user could have written does not count.

**Containers.** The guards also read, in Docker's own folder and not from `docker`, which does not run yet when the boot job asks, the restart policy of every container named `dreamference-…` or `ragon-forge`. One with another policy than `no` refuses, and the refusal names it. So the set-up converts them, and starts them in Docker's place (#1566):

- It writes the policy of each one to `containers.json` beside the record, by the container's ID, and only then gives the container `no` with `docker update`. It refuses if there is something to convert and Docker does not answer.
- A container that is made while a record exists gets `no` at once, and the label `ragon.restart` with the policy it would have had.
- `ragon-containers.service` (root, `ragon-rescue --containers`) runs after every start of Docker and after the boot job. It asks the guard, as every other start does, and then starts each container that Docker would have started: one that was started before, that has a saved policy or the label, and that no person stopped. For `on-failure` it must also have ended with an error, and for `on-failure:<number>` it is started that many times until a person starts it; `containers.tries` holds the count.
- A person's stop is Docker's own flag for it. Docker keeps that flag for every policy and clears it at the next start; only its folder shows it. The guard against a full memory kills a container's processes behind Docker's back. It writes such a stop to `containers.stopped`, and that counts until the container is started again.
- A container that crashed is started again through the node monitor. It looks every 10 seconds for a container that has ended, and writes `containers.ask`; `ragon-containers.path` waits for that file and starts the service. While the record lets nothing start it asks nothing, and it asks when that is over. The monitor decides nothing and needs no root rights. Both files belong to the account of the installation, and nothing in them can start a container that the rules above would leave alone.
- From the record on, a new container gets `no`. So the service, its path unit and the files it reads are there before the record, and the undo makes them again before the record goes. In between there is no moment at which a stop leaves a container that nothing starts.
- The undo comes to the containers last, when the record is gone, so that every container made from then on gets its usual policy. It starts those that are due, because Docker may have started before it and found the policy `no`. Then it gives each one its saved policy, or that of its label, and notes it in `containers.undone`. One that did not start gets its policy back too. It is noted as such and tried again when the node monitor asks and at Docker's next start, by the policy that it has then: if a person has given it `no` since, it stays down. If Docker does not run at that moment, the service does all this at Docker's next start.
- **The person wins.** A note goes before each policy that is given back. If the undo is stopped between the note and Docker's change, or right after it, and the container has `no` afterwards, that can be a person's choice. So the service then starts nothing and changes nothing there: it names the container, the policy it had and the commands that bring it back, and `ragon-rescue` ends with an error until the policy is back or the service goes.
- One that the guard against a full memory stopped keeps `no`, as without the set-up, and its line in `containers.stopped` outlives the undo. So another set-up and its undo leave it down too, until somebody starts it.
- A container that somebody asked for before the record went can appear after that, with the policy `no`. So the service stays until the next boot and does the same for such a container. Then the path unit goes, then the service, then the files: first `containers.json`, by which `ragon-rescue` finds the installation, and `containers.undone` last, so that no try after a stop takes a person's `no` for the one of the set-up. A set-up in between begins this anew: what was given back and has `no` now was given that by a person, and stays so. The same holds for a container of an earlier set-up that has `no` when a new one begins.
- The service, a try by hand, a set-up and its undo touch the containers one after the other: each holds `containers.lock` meanwhile, and looks only then whether there is still something to do. So `ragon-rescue --containers` checks the folder, takes the lock, and only then looks at `containers.json`: if that is gone, another run has finished the undo, and this one ends without an error. A list that is there and that a user could have written stays an error. One that has waited two minutes ends with an error that names the program at work. The file stays after the undo. A lock must be a plain file: a link at its name is not followed, and `containers.lock`, into which the number of the program is written, may have no second name. Otherwise the run ends with an error before it writes anything. `ragon-rescue --containers` writes its number only after it has checked the list and the place, so a run that refuses them leaves the lock as it was.

The same service starts containers by the launch record (§3), so that a version that comes back has its own images and arguments:

- Before a version is left, every container above is written to `containers.json` in the folder of its saved copies: the ID of its image, its arguments, environment, folders and networks, whether it ran, and the models that its arguments name, each with its revision. The arguments can hold a token, so only root may read the file. The image gets the tag `ragon-kept/<container>:<generation>`, which the clean-up of unused images leaves alone. The tag goes with the generation.
- A model is named by a snapshot folder, or by a repository name with `--revision`. Without that option the revision is the one that `refs/main` of the model cache names. The cache itself can be a link to another disk. Below it no link is followed, so nothing outside it is read, and no message repeats what the file says. A repository name stays in the arguments, because it can also be the name under which the model is served. `HF_HUB_OFFLINE=1` is set for every container that names a model. If a container that runs needs a model whose snapshot is in no cache here, the version is not left, and the message names both. A cache in a volume of Docker cannot be looked into; there the volume is what is checked.
- The check of a rollback looks for these images and models, and not for those that the release names.
- When the version is back, the service compares by container ID. A container that is still there is only started. One that was replaced is stopped, removed and made again by the ID of its image, through Docker's socket, which never pulls. The new one has the label `ragon.generation` with the version whose list asked for it. The service removes only the container whose ID the list names. Any other one under that name stays as it is, also if it was never started: the service names it and gives the entry up.
- `containers.wanted` is the one list of what is still to be put back. Whoever reads and writes it, an update or the service, holds `containers.lock` for the whole step, and the service asks the record before each container. An entry goes when its container is in place and its start was done or is not wanted any more; the file goes with the last entry.
- Before anything is removed, the image, the folders, the volumes and the revisions must be there. A volume without a name of its own comes back by the name that Docker gave it. What is missing is named, that container stays down, and the others start. The next start of the service tries again.
- A container that only the other version made is not removed. It stays down as if a person had stopped it.
- An update stops containers, which afterwards looks like the stop of a person. So what was written down when the version was left decides which ones run again, also for a new version, which has no containers of its own yet, and for a version whose rollback failed. What was decided later wins: a stop by the guard against a full memory or by a person, and a restart policy that a person took away. That is looked up again right before each container is started, because the ones before it can take minutes. Between the note and the return of the version a stop by a person cannot be told from the one of the update.
- Such a start counts for `on-failure:<number>` as any other one. It is written to `containers.tries` before Docker is asked, and settled afterwards or by the next run, so it also counts when the run is cut off in between. A container that ran is started once more even if the number is used up, because it had not crashed.
- An undo of the set-up puts back what is still on the list before it gives the restart policies back. In its last run, in a later boot, an entry that still cannot be put back goes if the container that it would replace is there: that one stays, and the service says so. It also runs as before if a run that was cut off had stopped it: right before that stop the entry gets the last start of that container, which tells this stop from the one of a person. If that one is gone, or a container that has to start does not, the entry stays, and the undo ends only when it is served. The message names the file to remove for whoever wants to do without the container.
- Docker makes what a list says with every right. So `containers.wanted`, and the `containers.json` of a version, are read only if nobody but an administrator can write them. Otherwise the run ends with an error that names the file, and touches no container.
- A container that was made again shows the ID of its image, and not the name, in `docker inspect`.

The states of an entry of `containers.wanted`, by what has its name when a run looks. The tests are in `ragon-rs/update-rollback/tests/units.rs`.

| What has the name | What the run does | The entry | Test |
|---|---|---|---|
| The container that was written down | starts it if it ran | goes | `an_update_or_a_return_starts_the_containers_that_it_stopped` |
| The same, stopped later by the memory guard | nothing | goes | `a_stop_by_the_memory_guard_wins_over_what_was_written_down` |
| The same, stopped later by a person | nothing | goes | `a_stop_by_a_person_wins_over_what_was_written_down` |
| The same, without its policy since | nothing | goes | `a_policy_that_a_person_took_away_wins_over_what_was_written_down` |
| The same, after a crash with one start left | starts it, and counts that | goes | `a_pending_start_counts_for_the_policy` |
| The same, and it does not start | says why | stays | `the_undo_keeps_a_container_on_the_list_until_it_has_started` |
| The container that the list names for removal | removes it, makes the old one, starts it if it ran | goes | `a_version_that_comes_back_gets_its_own_containers`, `a_container_that_is_made_again_has_its_anonymous_volumes` |
| The same, and an image, a folder, a volume or a revision is missing | says what, removes nothing | stays | `a_container_that_cannot_be_put_back_says_why_and_keeps_no_other_down` |
| The same, in the last run of the undo | says why, and that one keeps its place | goes | `the_undo_gives_a_container_up_in_the_next_boot` |
| The same, and a run that was cut off had stopped it | says why, and starts that one again | goes | `the_undo_starts_again_what_a_cut_off_run_stopped` |
| The same, and it does not start | says why | stays | `the_undo_keeps_its_list_until_what_it_stopped_runs_again` |
| The same, stopped by a person | says why, and it stays down | goes | `the_undo_starts_nothing_again_that_a_person_stopped` |
| Nothing: a run was cut off after the removal | makes it | goes | `the_undo_makes_a_container_whose_return_was_interrupted` |
| Nothing, and it cannot be made | says why, also in the last run of the undo | stays | `the_undo_keeps_a_missing_container_on_the_list_until_it_is_made` |
| One that an earlier run has made and started | nothing | goes | `an_entry_that_was_already_served_changes_nothing` |
| Any other container | leaves it alone and says so | goes | `a_container_that_a_person_made_and_never_started_is_left_alone` |
| Anything, while the record lets nothing start | nothing | stays | `the_list_waits_while_the_record_lets_nothing_start` |
| Anything, while another run holds the lock | waits, then refuses | stays | `an_update_waits_for_a_run_that_puts_containers_back` |
| Anything, when the version is left again | the next list takes the entry over | moves | `a_run_between_the_two_notes_of_an_update_loses_nothing` |
| Anything, in a list that a user could have written | refuses | stays | `a_list_of_containers_that_a_user_could_have_written_is_refused` |

What is on the disk when the machine stops right after a step, and what its next start does. First the engine, in a rollback; the return after a failure takes the same steps, with the version that was left as its target:

| Step | On the disk | The next start |
|---|---|---|
| The record says CLAIMED | both versions, nothing else changed | drops the claim |
| The files outside the versions and the list of the containers are saved | the same, and what the version that is left needs | drops the claim |
| The record says HELD, the services stop, the files of the target are put back | both versions with their saved files and lists | begins the rollback again, once |
| The record says CHECKING | the same | the same |
| `containers.wanted` is written | the list of the target; both saved lists are still there | writes it again |
| The lines for the containers that the target does not know are written and flushed | the same, and what stays down | the same; a line that is there twice changes nothing |
| This handing over fails | what was there before | nothing of the target was started, so the rollback does not end on it: the version that was left comes back. If that cannot be handed over either, the record stays HELD, both versions stay, and every start of the machine tries again |
| The services start and are checked | as after CHECKING | begins again once, then returns, or stays on the target if the version that was left was broken |
| The record says STABLE | the target is installed, its list is in `containers.wanted` | opens the services, cleans up, and the service of the containers does the rest |
| The clean-up | the version that was left goes, with its list | goes on with it |

Then the service, for each entry of `containers.wanted`:

| Step | On the disk | The next run |
|---|---|---|
| The stop of a replacement that is up is noted | the entry, with the ID and the last start of the replacement | takes the note away if it still runs, and begins again |
| The replacement is stopped | the same | removes it and goes on; the last run of the undo starts it again if the old one cannot be made |
| The replacement is removed | the entry | makes the container |
| The container is made | the entry; the container has the label of the version | knows it by the label and starts it |
| The start is noted in `containers.tries` | the entry, and a start that was only begun | Docker shows no new start, so it counts for nothing, and the container is started |
| Docker has started it | the entry, and the note | Docker shows another start, so it counts; the container is not started again |
| The start is settled | the entry, and the count | does not start it again |
| The entry goes, and the file with the last one | nothing is left to do | starts it only by its policy |

**Open:** a node that gets Docker only after the set-up, whose next update refuses and names the missing service.

**The undo** writes LEAVING, deletes G, puts the start settings back, lifts the fence and deletes the record last. Only the containers come after that (above). The write of LEAVING also marks G as being deleted. Each step can be repeated, and the installed version starts throughout. G goes while the fence is still closed, so nobody can have changed the old paths between their answer and the end of G. The fence is lifted only here. This is the one exception to "no update, rollback or recovery lifts that fence" below: in this state no file depends on it.

Uninstalling an adopted machine undoes the guards and the fence first. `ragon-rescue --undo`, as an administrator, does that undo for a machine that uses rollback: it asks first, or takes `--yes`, deletes every kept version, and does not ask for the switch. Afterwards the programs at the old paths, which are those of the day of the set-up, are the only ones, so it is for removing Ragon and not for turning rollback off. An unfinished update or rollback is finished first, and so is a set-up: until the old version has answered, `--undo` changes nothing, because G may be the only version that starts. On Linux and a Mac `ragon uninstall` runs it through `sudo` and then runs the uninstall of the client at the old path. On Windows a running program cannot be deleted, so there `ragon uninstall` names the command and stops; `install.ps1 -Role node -Uninstall` stops the service, runs the undo and goes on, and removes nothing when the undo fails. #219 covers it with the real guards and fence.

1. **Check** the target: seal, hashes, data, space, images and models. Services still run.
2. **Hold:** write HELD. Services refuse new work; a running job or open session ends the attempt and G stays. Then services stop. Each service holds its own lock while it runs, so holding every lock proves that all have stopped.
3. **Try T:** services start in order (accounts; node and model, if in the plan; web; code index; node monitor). They answer health checks and refuse work. A model starts only through the normal host-safety check.
4. **Commit:** one write stores T, the activation time, `previous` and the result, and opens T to work. For a rollback `previous` is empty. Then bridges, automations and last the Night Shift timer start.

**Failed check.** An update returns to G. A rollback returns to G if G was healthy at the start; otherwise T stays with the result `unhealthy`, an alert is sent, and nothing more is tried.

**The watchdog's deadline (R3).** The one admission is the write of HELD. A time inside a record is always older than the record, so no stored time can show that the write itself was in time. So:

1. Before CLAIMED, under the locks and after every other check, read the clock. After the deadline nothing is written. The time read is stored, and the attempt counts as spent from here on, until another update is committed.
2. Write HELD. This one is **provisional**: it stops every start, but it does not say that it was in time.
3. **The confirming read.** Before anything is stopped, read the clock again. After the deadline the claim is dropped: G stays, still running, with an alert. In time, the admission is confirmed, but only this running `ragon-rescue` knows it.
4. Only then hold and stop the services, and write CHECKING. This is the **durable confirmation**: it is written only after step 3 has passed.

Recovery reads no clock. CHECKING, or HELD with a retry, was written after step 3, so it proves an admission in time, and the rollback is finished as usual, even after the deadline and in another boot. A first HELD proves nothing, so it returns to G. The price: a power loss between HELD and CHECKING ends the only automatic attempt, also if step 3 had passed. A person can still roll back.

**The clock.** Elapsed time comes only from a clock that goes on while the machine is suspended and that nobody can set: `CLOCK_BOOTTIME` on Linux, `mach_continuous_time` on a Mac, `QueryInterruptTimePrecise` on Windows. Just before the commit its reading is stored in milliseconds, together with the name of the boot (`/proc/sys/kernel/random/boot_id`, `kern.bootsessionuuid`, `BootId`). It is read before the write, so an age is never too small. These cases are an unknown time: the update was committed in another boot, there is no reading now or none was stored, or the reading is lower than the stored one or than the one of step 1. An unknown time only alerts; there is no automatic rollback, and a person can still go back. So after a restart the watchdog never goes back on its own. The activation time on the wall clock is stored for people to read, and nothing is decided by it. The watchdog takes the age of the update from `ragon-rescue --status`, in whole seconds rounded up, and not from its own clock.

The deadline is 30:00 after that reading, to the millisecond: at 29:59 and at exactly 30:00 the rollback may start, one millisecond later it may not.

A virtual machine that its host pauses may not count the pause. #219 has to show what each clock does over a real suspend, and whether a fast start-up of Windows changes the name of the boot.

**The record holds** a format number, state, both generations, activation time for display, the clock reading and the boot at activation, `previous`, operation ID, who asked, retry count, result, for the watchdog the reading of step 1 and whether its attempt is running or spent, and until a set-up is finished or undone the last boot in which an old writer may have run, whether only the restart is missing, and the digest of old files that did not start. A program that a machine was set up with reads the record for good: it stays at the old paths, and until the next update it is `ragon-rescue` too, and it refuses a field or a state that it does not know. So `record.json` keeps its first states: KEPT is written as `adopting` with a result, FALLBACK as `stable` with a boot (empty if it has no name), and no other record has either. The older program starts the same version from them. It also keeps its first fields, and what came later is in `record-more.json` beside it: one entry for each of two records, the present one and the next, named by the SHA-256 of its bytes and written before the record. A record that an older program wrote finds no entry, and those fields are unknown. A field that is there twice refuses the record. The incident stays in the watchdog's own ledger. The attempt belongs to the installed update, so a new incident gives no second one. The field names are fixed with R1 to R3, not before.

**Older updaters.** 0.9.11 takes no shared lock. After the switch is on, its paths are fenced: the immutable flag on Linux (ext4, XFS, Btrfs, F2FS) and Mac, a deny rule that includes administrators on Windows. The Windows rule has a limit: a program that holds the right to restore files with that right switched on can still rename files past it. An administrator's console has it switched off, a session over ssh has it on. From its source, 0.9.11's `ragon update` should stop there too, because it first writes a new file into the folder, and its `install.ps1`, which moves files straight in, should get past; E3 has to show both. The boot check then finds the open files and the changed content, and no service starts from the old paths. The boot job makes that check of the open files at every later boot too: it names them, ends with an error and repairs nothing, and the services run as before. No update, rollback or recovery lifts that fence. Rollback is refused, and updates work as today, where the file system or the rights do not allow the fence, where a source checkout or a second 0.9.11 Python package is present, or where the app is installed and #217 cannot prove its opener.

## 8. Must be resolved first

From the review of revision 4. Each item states what a solution must do, not how. Where the note says otherwise, the note is not followed.

| # | Open finding | A solution must | Blocks | Proven by |
|---|---|---|---|---|
| **R1** | **Adoption recovery.** While the switch is being turned on, power can fail after the old paths have moved but before the fence and the restart settings are complete. At the next boot an unconverted service or a Docker container can start before `ragon-rescue` has checked the layout, and an old updater can write the plugin mirror or app outside `.install.lock` while files are restored | put a durable barrier against both starts and old writers in place **before** adoption, or its undo, changes a live path. **Design: §7, "Setting rollback up".** Neither changes a live path at all; G is sealed only from one version, counts only behind guards, fence and a restart, and after a failed set-up goes only in a later boot, behind the fence, when the old paths have started and answered. The first form was rejected for deleting G after a failed comparison, the second for sealing a mixture and for deleting G while an old writer could still act; the third needs a review, and assumes the default of owner point 7 | turning the switch on, on every platform (#216, #217) | #216 and #217 with a stop at every step; #219 with real power loss at those points |
| **R2** | **Fleet abort order.** A RESERVE request can arrive after recovery has released its rollout. The node then stays reserved with no runner | make the abort durable and repeatable, so that a node rejects every later RESERVE of the same rollout | rollback of more than one node (#218) | #218: abort first, then the delayed RESERVE; also abort twice, and a node restart between them |
| **R3** | **Watchdog deadline.** If the time reading equals the deadline and power fails before HELD is stored, only an expired CLAIMED is left. So the record that permits the rollback can first become durable after minute 30, which W6 and #198 forbid | have one durable admission point inside the window. The alternative is the owner's approval of a different deadline. **Design: §7, "The watchdog's deadline (R3)".** It keeps the deadline, on a clock that nobody can set. The first form was rejected because it trusted the wall clock; the revised one is accepted | automatic rollback by the watchdog (#198) | #198: before, at and one tick after 30:00, with a crash before and after each write |

Until the design of R1 is reviewed and proven by #219, no record is created unless the switch is on and the set-up command of §1 was run, on a machine kept for that test. Until R2 is closed the button offers one node. Until the design of R3 is reviewed the watchdog only alerts on an installed machine.

## 9. Owner points

| # | Question | Recommended default |
|---|---|---|
| 1 | Whole version, or signed programs only? | **Whole version.** Differs from the default in [Admin UI](DREAMFERENCE_RAGON_ADMIN_UI.md) §7.7 and its open question 9 (signed programs only). Those are changed once the owner decides |
| 2 | When is it switched on? | **Off** until #219 passes and the owner approves |
| 3 | Data the older version cannot read? | **Refuse and say why** |
| 4 | Admin button where administrator rights are needed? | **The Linux root helper**, with one verb that takes only a generation. Elsewhere show the command to run |
| 5 | Watchdog, if the rollback would load the model? | **Alert only.** This narrows the ruling on #164 |
| 6 | Accept that there is no way back from 0.9.12 to 0.9.11? The first rollback is then 0.9.13 to 0.9.12 | **Yes**, stated in the release notes. 0.9.11 has no entries and does not know the record |
| 7 | Turning rollback on needs administrator rights and one restart per machine, on Linux too. Accept? | **Yes.** Without the restart, an older updater that is still running cannot be ruled out |

## 10. Tests the sub-issues must pass

Fixtures use a stand-in for the fence and the restart; the real ones are proven only in #219. Both test versions are 0.9.12 or later (point 6).

**#216 (59-B), Linux**
- B1. Update N to N+1, roll back with no network: every program, the Python environment and the launch record are N, and the launcher starts.
- B2. A volume without room stops the update before any file changes, and the message names both sizes.
- B3. Switch off: no previous generation is kept, and `--rollback` is refused with a clear line. The same after the switch was on, and the next update still commits through the record.
- B4. Missing or broken guarded entries, disabled or broken boot recovery, and a container with independent restart each refuse before the first hold. After adoption, crash and reboot before and after every record write, service stop, start and restore. Automatic and manual starts obey the record even with recovery withheld, and an unreadable record refuses all starts. No service or container of the wrong generation runs, and T does not auto-start from CHECKING or take work before commit.
- B5. The real 0.9.11 updater and installer, as user and as root, from the same and a second client folder: no generation, entry or record changes.
- B6. A running job, a missing image or model, a changed file in `previous`, and a store in an unknown format each refuse. The installed version keeps running.
- B7. No terminal and no `--yes` refuses; answering no changes nothing; a second rollback is refused.
- B8. `ragon-rescue --rollback` works with a launcher that cannot start.
- B9. R1 on Linux: an old updater that the restart ended halfway, so that launcher and runtime are of two versions, costs neither G nor the way to start it. An old updater that is halfway when the set-up starts: the set-up refuses, and no G is sealed. One that writes after a comparison, or between two tries in one boot: G stays.

**#217 (59-C), Mac and Windows**
- C1. For each layout, client and node: update, roll back, version N is back, and the app and the service start N.
- C2. Switch off: refused with a clear line, and today's automatic return still works.
- C3. B2, B4, B5 and B6 on both platforms, with their own updaters, installers, service entry points and boot jobs. Exercise independent container restart wherever the platform uses it.
- C4. The Windows service entry and the app opener start the right generation, or refuse.
- C5. R1 on both platforms, as B9.

**#218 (59-D), Admin**
- D1. The generation rollback button shows only with the switch on and a previous generation kept. A never-adopted node still offers its legacy Admin action.
- D2. Confirm runs the rollback; cancel does nothing; someone who is not an administrator gets 403.
- D3. A node that updates between the confirmation and its reservation: no node changes.
- D4. The runner is interrupted in each state of the rollout: no node is skipped and no operation runs twice.
- D5. A node fails halfway: the rollout stops, and the page lists both groups.
- D6. R2.
- D7. The stubbed update in `tests/test_admin_x14_3.py` is replaced by a real update of a test install.
- D8. Off and never adopted, an authorized old nodes-only request restores an existing legacy backup and returns `unavailable` without one. After adoption, the same request returns 428 while on and 409 `rollback_disabled` after switching off, including on a node reached through a peer. Existing backups stay inert and the stash is no longer written in both adopted states.
- D9. The receiving node refuses missing confirmation, a stale generation pair, different target identities or a changed order without changing files or starting rollback. Include a node that changes between preflight and receipt.
- D10. After all nodes reserve, revoke the peer pairing or the confirming admin's permission before dispatch. Repeat during an interruption and resume. The receiving node refuses in each case, and the rollout stops there without changing that node or any later node. Earlier commits remain listed.

**#219 (59-E), real installs on Spark, Mac, Windows and AMD Linux**
- E1. Update, network off, roll back: every version of B1 reported, and the node answers.
- E2. Data written after the update, files and accounts are unchanged.
- E3. The switch is turned on with its restart, and the fence holds against the real 0.9.11 updater.
- E4. Power loss at the points of R1 and at the post-adoption hold and checking points in B4. On real reboot, show that manually started services, automatic service starts and independently configured container starts cannot bypass the guard during recovery, including when the boot job fails to run.
- E5. `ragon-rescue --rollback` with a broken launcher.

**#198, watchdog:** one second before, at and one second after 30:00, with power loss before and after each write; a write that ends too late; the wall clock set back between the two readings; a suspend across the deadline; a restart before CLAIMED; the incident survives; and an unknown time, a held lock, a missing previous version or a rollback that would load the model each only alert.
