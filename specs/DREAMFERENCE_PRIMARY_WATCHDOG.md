# Last-resort watchdog on the primary

**Status.** 0.9.12 design, tracker #164. Owner rulings W1–W5 are incorporated below. The primary monitors itself. [Node health](DREAMFERENCE_NODE_HEALTH.md) covers the fleet. Rollback depends on the local previous-version facility in #59 ([update rollback](DREAMFERENCE_RAGON_UPDATE_ROLLBACK.md)).

## 1. Requirements

1. **W1 — Independent supervision.** Install a minimal standalone native executable on the primary (including a single-node primary). Statically link its product logic and import only unavoidable platform facilities. Startup, probes, ledger, local status and alerts run without Python, a database, the model, web service or a messenger bridge. Register restart-always with systemd, launchd KeepAlive or Windows SCM failure recovery. Reserve and lock the working set under a fixed 16 MB watchdog memory ceiling, cap allocations and verify native OOM protections. Report missing protections and skip dependent repair steps. Qualify hardware timer recovery on every box under W4, alongside OS restart recovery. Disable acting immediately when primary ownership is lost or ambiguous.
2. **W2 — Probe and arbitrate.** Probe application readiness with deadlines, including a live process that stops responding. Read local disk, memory pressure, model readiness, update state and native manager restart status. Distinguish deliberately disabled, updating and transient startup from failed. Report all expected primary services. Ordinary recovery gets its full bounded time first. Stand aside during manual update, including across restart. Acquire the local repair lease before spending attempts. The privileged authority alone owns the lock, ledger and manager identity in protected machine state. Node-monitor and update use authenticated, role-specific local requests. Node-monitor reports health and observes reservations. It cannot hold an exclusive lock or write the ledger. The update authority registers a verified update transaction using crash-recoverable manager state. Use bounded requests, deadlines and one atomic action reservation. Recheck update and incident state while reserving. An ambiguous active update suspends repair. Never expose a repair command through a network listener. Build-time enums define every action.
3. **W3 — Fault-to-action order.** A step applies only to the independently verified fault that authorizes it. Re-probe after each step and stop on recovery. Record execution, wait and inapplicability. Use the fixed service manifest in NODE_HEALTH §2. Bring up web before its bridges, start the index only if enabled and resources permit, and restore the reporter. Never include a model-starting parent in the group. Count managed service attempts under the shared incident rule in NODE_HEALTH N3, including a service acted on through a group. Cache deletion accepts only listed, regenerable Ragon caches with verified ownership, no links or crossings into models, accounts, repositories, user files, telemetry evidence, rollback files or the guard ledger. No network download.

   | Independently verified fault | Eligible actions in escalation order |
   |---|---|
   | Ragon service dead or hung after ordinary recovery | Restart that unit, then eligible dependency-ordered services if an independently verified dependency fault warrants it. W6 applies only to proven update startup failure. W4 software reboot is last resort only if all applicable softer steps have failed and reboot satisfies host-safety checks. |
   | Full disk | Reclaim only manifest-listed caches. If no safe reclaim is possible or space stays exhausted, alert. |
   | Sustained startup failure tied to the committed update | Applicable softer service/cache actions, then W6 while eligible, then W4 only if all applicable softer actions have failed and the reboot is independently safe. Once the W6 deadline is missed for that fault, alert only. |
   | `model_down` | One guarded W5 start on an eligible primary. Otherwise alert. Refused, skipped or failed model startup cannot authorize group service restart, version rollback or a software reboot. A separate service fault cannot be used to circumvent a blocked model start. Paths that would indirectly load the model must satisfy W5 and its already-spent reservation. |
   | Unsafe memory, missing protection or unverifiable state | Alert and show the reason. Skip actions requiring the missing or failing protection. |

4. **W4 — Software reboot and hardware resets.** Software may ask for one reboot per fault only after all applicable softer steps have failed. Flush its durable reservation before invoking it. After reboot, the same unresolved fault stays alert-only for software repair. Hardware expiration is outside that reservation. Use the native hardware reset timer on every box, with OS restart-always alongside it. The timer may reset a box more than once for the same fault. A hardware reset never grants a new software allowance.

   W-B2 must qualify the following anti-wear design on each supported platform. Persist the arm generation, reset evidence and consecutive-reset history in reserved protected storage independent of release and cache files. Sync evidence before first arming and on reset recovery before another arm. Use a finite reset-streak budget allowing repeated hardware resets, separate from W9's software guard. Keep it across power loss and interrupted boot. Reconcile native reset cause and the last armed generation at earliest boot. The boot path must stop autonomous resets at the streak limit even if the application never starts. Unknown reset state, failed durable storage or unqualified early-boot cutoff inhibits re-arming and remains visible as a fault. A new boot is insufficient to clear the streak. Require W9's verified recovery after reporting it. Test graceful shutdown and intentional restart as well.

   Record each reset durably before any re-arm. On a reset, queue one persistent incident alert with the reset count and later exhaustion state. Require acknowledged delivery to the configured Matrix homeserver before re-arming after a reset. Preserve the pending alert and show it on the local page while delivery is blocked by air-gap, credentials or network. Acknowledgment covers acceptance by the configured service. An unreachable recipient does not create an egress exception. At the streak limit stop further hardware resets for the unresolved episode and keep alerting per W7's bounded policy. A platform unable to qualify these guarantees reports hardware protection unavailable and fails W-B2 platform acceptance. OS supervision continues during that gap.
5. **W5 — Primary model exception.** One local model-start attempt per incident, only on the confirmed primary, with fresh low pressure and successful `check_host_safety()` through the same normal start entry point used manually. The Spark path preserves memory reserve, load-plan and in-load PSI guard. Invoke the protected, fixed manual-start entry point through an isolated bounded child with a deadline, safe cancellation, fixed arguments and authenticated launch result. Only this action may need the manual-start runtime. The watchdog's native core and alerting remain independent. Missing platform preflight or in-load protection, stale pressure or insufficient memory skips the step and shows the reason or unavailable control. Never invoke an engine executable, service-manager model restart, or container start directly. Prevent group restart, version rollback and software reboot from loading a model outside this gate or granting another attempt.
6. **W6 — Update window.** Permit a single offline rollback to the immediately preceding installed release through #59 only when sustained startup failure is proven and applicable softer steps are exhausted at or before minute 30 after the committed update's activation. Atomically authorize and start the offline transaction by that inclusive deadline. A new authorization one tick later is forbidden. Send an alert instead. With missing previous files, unknown time, concurrent manual update or healthy services, alert without changing versions. Preserve accounts, settings, models and the loop ledger across the version change.
7. **W7 — Alerts and status.** Serve a plain read-only page on the primary's loopback only in 0.9.12. Reserve TCP port 3197 for this listener and register it in the local service/egress inventory and OBSERVABILITY O7 deny targets. Bind only loopback using explicit IPv4/IPv6 addresses, and require exactly one `Host` equal to `127.0.0.1:3197` or `[::1]:3197` for the bound family. Refuse mismatched, forwarded or ambiguous authorities, cross-site browser requests, action methods and any non-read-only path. Emit no CORS headers and set `Cache-Control: no-store`. Keep state, last probe and durable action history available with all other Ragon services stopped.

   Use one independent Matrix sender with its own independently revocable key under protected secret storage. Send content-free events only to authorized admins in a protected local recipient snapshot without depending on account or bridge services at send time. Limit retries, coalesce duplicates and recheck recipient authorization. At effective air-gap on or unreadable policy, disallow external delivery and retain required local evidence. Audit page binding, request validation, sender destinations and DNS under off, configured and air-gapped conditions. Two-family security review covers the privileged service, sender secrets, listener, timer behavior and release manifests before landing.

## 2. Loop guard and platform contract

8. **W8 — Persistent counters.** Keep two bounded, generation-numbered records with integrity checks in protected machine state independent of release and cache directories, and a bounded action log on reserved space. Persist incident generation, active fault set, update generation, step attempt counts, failed-ladder count, model-attempt and reboot-reserved bits, next permitted action and recovery evidence. Keep W4 hardware evidence separate from software reservations. One writer holds the OS lock. Flush new record and directory/replacement metadata before side effects. A missing ledger on an established install, corrupt or ambiguous write, exhausted reserve, clock rollback or interrupted migration means alert-only. Only a verified first install initializes counters. A new boot, PID, update, second symptom or change in wording cannot start a fresh allowance. An uncertain side effect consumes its reservation.
9. **W9 — Bound and clear.** Allow one try per eligible software step and one failed ladder. Use 15, 30, 60 and 120 seconds between successive applicable escalation actions. Probe before proceeding. A healthy probe immediately stops escalation. Clear the episode after ten minutes of verified passing checks with no missing or failed interval. Store recovery evidence across process restarts without counting gaps as healthy. The single model-start and software-reboot allowances survive reboot. Hardware resets retain their separate W4 streak and do not spend the software reboot reservation. Sender retries cannot trigger repair.

   | Step, in order, where it applies | Tries per episode | Wait before the next step |
   |---|---|---|
   | Restart the failed service | 1 | 15 seconds |
   | Restart the service group | 1 | 30 seconds |
   | Reclaim caches | 1 | 60 seconds |
   | Start the model | 1 | 15 seconds |
   | Roll back the update | 1 | 120 seconds |
   | Restart the computer | 1 | the ladder has ended |

   The ten minutes that clear an episode allow at most 30 seconds between two samples. While a manual update runs, no step is requested, none is spent and no passing time counts: the due step follows once the update has ended, and the ten minutes start again.

10. **W10 — Fixed scope.** The watchdog adds **no** forced-command verb. The only new fleet verb across these specs is `monitor-restart <service-key>`, with three remote service keys and no model key. The watchdog uses the following local manifest, subject to packaging and installation of each independent service. Disabled, missing or aggregate units cannot be restarted by substituting another name.

| Platform | Local eligible service identities, in manager scope | Watchdog supervision and model exception |
|---|---|---|
| Spark | User units in the install-pinned service UID and manager: ragon-web.service, ragon-code-index.service, ragon-node-monitor.service, and ragon-chat.service. System unit ragon-signal.service | Separate system unit ragon-primary-watchdog.service, Restart=always. Model only via guarded manual-start operation. |
| Mac | System launchd labels ai.dreamference.ragon-web, ai.dreamference.ragon-code-index, ai.dreamference.ragon-node-monitor, ai.dreamference.ragon-chat, ai.dreamference.ragon-signal | Separate ai.dreamference.ragon-primary-watchdog LaunchDaemon. Never kickstart the enclosing node LaunchDaemon as a repair. |
| Windows | SCM services ragon-web, ragon-code-index, ragon-node-monitor, ragon-chat, ragon-signal | Separate ragon-primary-watchdog SCM service with recovery actions. Never restart the enclosing node service as a repair. |

## 3. Build and fault matrix

| Step | Delivery and acceptance | Depends on | Box |
|---|---|---|---|
| W-A M | Role gate, probe interface, persistent state machine and fake manager. Simulate every crash point before/after durable reservation and native call, power loss, corrupt ledger and simultaneous faults. Prove the same fault gets at most one software reboot and one model attempt. Test update lease races, forged peer requests, preserved attempts and exact clear time. | none | fixtures |
| W-B L | Package native services, working-set protection and OS restart. W-B2 qualifies hardware timers, the early-boot cutoff and durable alert-before-rearm, including repeated hardware resets, failed delivery, missing evidence and a hung boot. Record actual protection and acceptance gaps. | W-A | Spark, Mac, Windows |
| W-C L | Local manifest, service and group repairs, cache reclaim, guarded model exception and #59 integration. Kill/hang each service. Fill a disposable volume and fail updates before/at/after deadline. Verify recovery or terminal alert with files and accounts intact. Test low, high and stale pressure, missing protections and manual gate refusals. Verify a refused model start cannot escalate indirectly. | W-A, N-D manifest, #59 for rollback | native test installs |
| W-D M | Independent sender and plain status page. Disable web, accounts and every bridge. Receive one test alert and load read-only status. Revoke a recipient, expire credentials, turn air-gap on during retry and test Host, origin, methods, cache headers and non-loopback access. | W-A, parallel with W-B | fixtures then three platforms |
| W-E M | Integrated fault injection on disposable primaries, including service manager exhaustion, full ledger, one software reboot, repeated hardware resets, streak exhaustion and persistent fault after reboot. Verify last action survives, sender egress and resource ceilings. Two-family review and platform sign-off. | W-B, W-C, W-D | Spark, Mac, Windows with reboot authorization |

The W-A core uses `[features] primary_watchdog`, off by default. Its named policy
parameters implement W9's limits and waits, with a separate 15-second observation
wait after the single guarded model-start attempt.

W-B1 is the crate's `service` module: the systemd, launchd and Windows service definitions with
their install and removal steps. With the switch off, or away from the confirmed primary, the
install does nothing. The releases bring the program (W-D) beside `ragon`; nothing starts it by itself, and no
installer calls it.

W-C1 is the crate's `manifest`, `repair`, `reclaim` and `shared` modules, behind the same switch.
`Repairs` decides what may be done, for the sample and once more right before the action. A
`Machine` reads and acts: the `linux` module on Linux, `mac` with `launchd` on a Mac, `windows` on
Windows.

- **Services.** The names of W10 and no others. A service that is off is left off. A name that is
  taken by something Ragon did not install in this form is reported and never touched.
- **Hangs.** Only the web server's can be told: it takes connections and answers none for 60
  seconds. A closed port proves nothing. Chat, Signal and the node monitor are repaired once dead.
- **Short lives.** A service whose manager starts it again and again is dead too, once that has gone on
  for 60 seconds (tracker #2068). It counts also when it runs at every look, each time as another process:
  from the second change on that comes within 30 seconds of the one before. One change alone is a restart
  by the user. Such a service stays dead until one of its processes has lived for 30 seconds, and gets the
  same bounded repair as any other. On Linux it is asked for as that of a service that hangs, because
  systemd has not given up on it.
- **Not yet.** The model is watched and alerted on, but not started: the manual start has no
  way to ask for its safety check alone. A rollback (#198) is refused.
- **Restart of the computer.** Once per episode, after every softer step that applies to a failed
  service was tried: a restart that was skipped for any other reason than spent tries stops it, and so
  does a full or unreadable disk. It happens only where nothing would load a model at boot (W3): on
  Linux, no container has a restart policy or the `ragon.restart` label that Ragon's containers service
  reads. Where the model server or a sidecar starts itself, the restart is refused and the status page
  says so. On a Mac and on Windows this cannot be told yet, so it is refused there.
- **A watchdog that hangs.** On Linux its loop tells systemd that it runs; after 300 silent seconds
  (`WatchdogSec`) systemd ends it and starts it again. An installed watchdog gets this with the next
  `install`. launchd and Windows have no such facility in this form.
- **Shared tries.** On Linux the account's services are looked at and restarted by
  `ragon-node-monitor watchdog-repair`, run as the installation's account. It answers one word and
  keeps the three tries of NODE_HEALTH N3, also for a service that runs and does not answer, which
  only the watchdog can tell. While another watcher repairs or a wait runs, the watchdog waits.
  Signal is a system service, so the watchdog restarts it itself, once per incident.
- **On a Mac.** All five names are launchd's system services, so the watchdog reads and restarts them
  itself, once per incident; the shared tries need the node monitor, which no Mac has yet. Ragon's own is
  a service whose definition is `/Library/LaunchDaemons/<label>.plist`, whose program is in
  `/usr/local/lib/ragon`, and both of which only root can change. That holds for every folder above them,
  and also for the access list that macOS keeps beside the mode (tracker #2069): an entry that lets anyone
  but root change a file or folder opens it, and so does a list that cannot be read, a volume that ignores
  owners, or a link. `install` and the watchdog's own folder use the same check. Nothing
  installs the five in this form yet: `ragon web start` writes an agent of the account's login session,
  which is reported and left alone. launchd never says that it gave up, so a service that has not stayed
  up for 60 seconds is dead.
  A service that ended without an error, or was stopped, switched off or unloaded, is off. A restart waits
  until the service's own `ThrottleInterval` has passed. Locked memory and protection when memory runs
  out do not exist for a macOS process and are shown as unavailable. An update is seen by asking the
  kernel who holds its lock, without taking it.
- **On Windows.** All five names are services of the service manager, and the watchdog asks it directly
  and restarts them itself, once per incident. Ragon's own is a service that starts with the computer,
  whose program is in `C:\Program Files\Ragon\current\bin`, alone or behind `ragon-rescue --start`, and
  that program and every folder above it belong to administrators and can be changed by nobody else.
  Nothing installs the five in this form yet. Windows does not say that it gave up either, so the
  60 seconds of the Mac hold here. A service that ended without an error, or was stopped, or does not
  start with the computer, is off. A restart asks the service to stop, and ends its program after 30
  seconds if it does not. After that wait the switch and the role are read again, before the program is
  ended and once more before the start (tracker #2073): switched off, or no longer the primary, the
  service is left as it is then, also stopped, and its restart is not spent. The
  watchdog keeps 15 of its 16 MiB in memory by a hard working-set minimum.
  Protection when memory runs out does not exist for one Windows process and is shown as unavailable.
  Memory pressure is low while a tenth of the memory, or 8 GiB, is free. An update is seen because
  Windows refuses to read its locked file; no lock is taken.
- **Group.** Only after the web server has failed in this incident, and only the services that
  failed. The web server comes first; a bridge is not started while the web server does not answer,
  and the code index not without a fresh reading of low memory pressure.
- **Caches.** One listed folder: `~/.cache/dreamference/tmp`, which Admin's clean-up empties too. A
  file is deleted only if the installation's account or the system account owns it, it has one name
  and it is on the home's volume. No link is followed, also not one that is put there meanwhile.
  On Windows no file is deleted, because that cannot be done there yet without following a link; the step
  is shown as skipped.
- **Model.** One start, only through the manual start, with locked memory, protection when memory
  runs out, a low pressure reading of at most ten seconds ago, the safety check and the load guard
  all in place.
- **Page.** The status page lists the services left alone, what is unavailable on this computer and
  every skipped repair with its reason.

W-D is the crate's `alert`, `status` and `console` modules, behind the same switch. The program's
loop calls `Console::step` in place of `tick`: one evaluation, at most one alert attempt, and the
status page. The page shows the last outcome, the last probe, the ledger's action reservations for
the current incident and the alerts, without an account name.

- **Program.** `ragon-primary-watchdog` (the crate's `program` module). `run` is what the service
  starts: every 5 seconds it reads the switch and the role again and calls `Console::step`. It
  reads and repairs through W-C's `Machine`. A role file that cannot be read is an unknown role: no page and
  no alert. `test-alert` leaves a request in the watchdog's folder, and the running program sends it.
- **Install, on Linux and on a Mac.** After `setup`, `sudo ~/.local/share/dreamference/ragon/bin/ragon-primary-watchdog
  install` copies the program to `/usr/local/lib/ragon`, where only root can change it, and starts the
  service. With the switch off, or away from the primary, it refuses and changes nothing. An update of
  Ragon does not renew that copy: run `install` again. `uninstall` removes the service and the copy, and
  with `--purge` the key, the recipients and the ledger too. The copy goes last, only when the rest went, so
  that it can be run again. `ragon uninstall --node` calls
  it first; without `--node` the watchdog stays and is named, since it may be another account's.
  On an Intel Mac where Homebrew's account owns `/usr/local/lib`, `install` refuses and names the folder:
  that account could change a program that root runs.
- **Install, on Windows.** The same commands, in a terminal that was started as administrator, with
  `ragon-primary-watchdog.exe` from the client's folder. The copy goes to
  `C:\Program Files\Ragon-Primary-Watchdog`, outside of the folders that an update changes. A copy that
  removes itself is only renamed, and goes when the computer starts again. `install.ps1 -Role node
  -Uninstall` calls it first, before the services that it watches, and deletes the renamed copy too; the key
  and the records go with `-RemoveData`. What cannot be removed is named with the reason and the commands,
  and the node's uninstall goes on (tracker #2072). A service of the watchdog's name that runs any other
  program, also one whose path only begins with the copy's, stays and is named (tracker #2248).
- **Setup.** `ragon-primary-watchdog setup --home DIR` takes `{"sender": …, "recipients": …}` on
  standard input, each part in the form of its file below. It refuses what the sender would refuse,
  never repeats its input, and creates the folder (0700), both files (0600) and the ledger. Later,
  `setup` with either part replaces that part alone and never makes a new ledger. The folder is
  systemd's `StateDirectory`, or `/var/lib/ragon-primary-watchdog`; on a Mac
  `/Library/Application Support/ragon-primary-watchdog`. On Windows it is
  `C:\ProgramData\Ragon-Primary-Watchdog`, made with an access list for the system and administrators
  only. One that is there already and that another account owns or can open is refused.

- **Key.** `sender.json` in the watchdog's protected folder, mode 0600: `id`, `homeserver`,
  `access_token`, `expires_at` (Unix seconds). It is a login of its own Matrix account, never a
  bridge's. The homeserver is `http://` and a literal loopback address with a port, so the sender
  looks up no name and the token crosses no network. A homeserver elsewhere needs an HTTPS
  transport, which does not exist yet.
- **Rotation and revocation.** Log the old key out at the homeserver and replace the file with a new
  `id`. A 401 answer stops every send until a key with another `id` is there. The bridges' keys are
  untouched.
- **Recipients.** `recipients.json`, same folder and mode: `issued_at`, `expires_at` and
  `recipients`, each an administrator's `account` and direct `room`. The accounts side writes a new
  one when an administrator is added or revoked, and at least daily: after 24 hours, or after
  `expires_at`, it authorizes nobody.
- **Attempts.** The switch, role, air-gap, key and recipients are read again before each attempt.
  Any of them stops the send and keeps the alert pending. Five attempts for each recipient, after
  waits of 15, 60, 300 and 900 seconds, or longer if the homeserver asks (at most an hour). The
  count is on disk before the attempt. The same incident is one alert, and a retry repeats its
  Matrix transaction id.

## 4. Open design details

- W-B2 is unblocked for design and qualification. Freeze the finite hardware streak and timer windows after validating the native driver and early-boot cutoff on Spark, Mac and Windows. Record unsupported controls and bring any platform that cannot meet universal hardware coverage back for an owner decision. The action log and alert path must survive repeated resets in the platform proof.
- W-A will size and reserve the action log. The 4 MiB action log is a proposal. The 16 MB memory ceiling is fixed at 16,777,216 bytes. The ledger is fixed at 2,048 bytes: two records of 1,024.
- W-D's program and its setup exist, and nothing calls them. Open: the release that ships the program, the installer that starts its service, and the accounts side, which logs the sender in, opens each administrator's direct room and gives `setup` a new recipient list at least daily.
- W-C depends on #59 for the protected update generation, activation timestamp, atomic offline rollback interface and preservation of the watchdog's reserved state. Missing contract means no autonomous rollback. The contract is three calls of `ragon-rescue`: `--status`, `--rollback --check --json` and `--rollback --watchdog=<update>`. The watchdog links none of its code and reads none of its files. It reports a fault as a failed update only if the service has not been ready once since the activation. A machine with neither the program nor an update record has no previous version, and its other repairs are unchanged. If the program is there and gives no usable answer, W2 applies: the update state is ambiguous and repair waits.
