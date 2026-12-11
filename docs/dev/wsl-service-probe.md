# The WSL2-at-boot probe (sidecar row SC1)

Row SC1 of `specs/DREAMFERENCE_RAGON_NODE_SIDECARS.md` (W4) asks one question: does a WSL2
distribution start at boot, with nobody signed in, under a non-administrator service account,
and keep running? If not, the fallback is a scheduled task at startup under the same account.
If neither works, the WSL sidecar item is BLOCKED.

## The answer so far: not determined

**W4 is undetermined and row SC1 stays open.** It closes only when the corrected harness below
has produced actual unattended-boot evidence on a box with WSL (stage 4's `VERDICT` lines) and,
if the service variants fail, the result of the same-account startup-task fallback.

On 2026-12-10 the question could not be put to WSL. None of the four Windows fill boxes has
WSL installed: `VirtualMachinePlatform` and `Microsoft-Windows-Subsystem-Linux` are Disabled on
each one. Enabling them takes a restart, and no box is restarted while the owner is away
(DECISIONS 12-04). So W4 has neither a yes nor a no yet. The answer comes from the owner's run
below, which needs three restarts.

What could be done without a restart was done on one fill box: a rehearsal of the whole harness
with a stand-in payload (a `cmd` loop instead of `wsl.exe`). Nothing in it says whether WSL
itself works. It does show what Windows does with the service accounts, the services and the
tasks the real run depends on. Every Windows feature was left as found.

## Required results: none obtained yet

| Required evidence | State |
| --- | --- |
| Unattended WSL2 result: a distribution started at boot with nobody signed in under a non-administrator service account, still running afterwards | NOT OBTAINED (needs the authorized Windows run with WSL enabled) |
| Same-account startup-task fallback result, when a service variant fails | NOT OBTAINED (same run) |

`-Phase afterboot` prints PASS for a variant only when the evidence written after the boot shows
the variant account's own SID, the noninteractive session 0, a non-administrator host, no interactive
logon session between the boot and the host's start, a fresh heartbeat and a rising distro uptime.
Row SC1 stays open until those two rows hold real results.

## The harness: `scratch/sc1/`

| File | What it is |
| --- | --- |
| `sc1-host.cs` | One small .NET Framework program, built on the box with the stock `csc.exe`. As a service (`service <variant>`) or under a task (`run <variant>`) it does three things: records who it runs as (user, SID, session, interactive or not, admin or not, profile paths, whether HKCU is writable), runs the variant's `payload.cmd` and logs its output, and writes a heartbeat every 10 s. On stop it runs `stop.cmd`. `rights add\|remove` grants or removes a logon right through LSA. |
| `sc1-probe.ps1` | The phases: `snapshot`, `enable`, `setup`, `start`, `check`, `cycle`, `arm-boot`, `afterboot`, `cleanup`, `disable`. Every change can be previewed with `-DryRun`. `-Payload wsl` is the real run; `-Payload standin` is the rehearsal. |
| `sc1-owner.ps1` | The owner's run in five stages, with the restarts between them. |
| `evidence/` | The rehearsal's output, scrubbed of the host name, logins and machine SIDs. |

With `-Payload wsl`, each variant does the following under its own account:

1. Imports its own throwaway distribution `SC1-<variant>` from the pinned Alpine minirootfs
   (3.25.0, sha256 checked).
2. Runs SC4's one-shot start (`wsl -d … --exec /bin/true`) and lists the running distributions
   at +0, +20, +60 and +180 s. This shows whether a one-shot start idles out.
3. Holds the distribution with a keep-alive loop that prints `distro-alive uptime_s=…` every
   30 s.

The variants:

| Variant | How it starts | Account |
| --- | --- | --- |
| `svc-virtual` | Windows service | `NT SERVICE\RagonSc1-svc-virtual`, a virtual account like the node's `NT SERVICE\ragon-node` |
| `svc-user` | Windows service | local non-admin user `RagonSc1Svc` (SeServiceLogonRight) |
| `task-user` | scheduled task, at startup, logon type Password | local non-admin user `RagonSc1Task` (SeBatchLogonRight) |
| `task-svc` | scheduled task, at startup, logon type Password | `RagonSc1Svc`, the same account as `svc-user` |
| `task-s4u` | scheduled task, at startup, logon type S4U | `RagonSc1Task` |
| `task-virtual` | scheduled task, at startup, logon type ServiceAccount | the virtual account above |

## The rehearsal (2026-12-10, stand-in payload, no restart, nobody signed in)

| Check | Result |
| --- | --- |
| Register `svc-virtual`, `svc-user`, `task-user` from an admin ssh session | Registered. |
| Register `task-s4u` | **Refused**, "Access is denied", both from ssh and from a SYSTEM task. S4U is not available to this local account on this box, so the fallback cannot use it. |
| Register `task-virtual` | Refused from ssh ("No mapping between account names and security IDs"). **Registered from a temporary SYSTEM task** (`Register-AsSystem` in the probe). |
| Start all four from ssh | All four ran in session 0, interactive=False, admin=False, with HKCU writable. The virtual account's profile is `C:\Windows\ServiceProfiles\<name>`; the local users' profiles are under `C:\Users`. The Password task ran from an ssh-started `Start-ScheduledTask`. |
| Survival after the ssh session ended (3 min) | All four heartbeats were under 7 s old, with the same payload pids. |
| Stop and restart (the `cycle` phase) | No host process was left after the stop. All four were back within 15 s of the restart. |
| Cleanup | Services, tasks, the task folder, the logon rights and both users were removed, and the logon rights matched the baseline. **Three profiles stayed loaded**: the User Profile Service (`ProfSvc`) kept handles on their `_Classes` hives after the last process exited, and `reg unload` was refused. They should be removable after the next boot. Cleanup now also removes leftover `RagonSc1` profiles by path, and the owner's run calls it in the stage after each restart (stages 2 and 5). Whether that works after a boot is not verified until the owner's run. |

Evidence: `scratch/sc1/evidence/` (`setup`, `start-check`, `check-after-signout`, `cycle`,
`s4u-retry`, `cleanup`, `cleanup-2`, `dryruns`, `snapshot-diff`). The only snapshot differences
are the three profiles and services that Windows starts and stops by itself. BITS switches
between demand start and auto start about every 10 minutes on that box (814 events in 14 days),
which has nothing to do with the probe.

## What this means for SC4 (a likely gap, to confirm in the owner's run)

- **Who owns the distribution.** WSL registers distributions per user (`HKCU\…\Lxss`).
  SC4's installer (PR #238 as of 2026-12-10) imports `Ragon` in the elevated admin's session,
  while the node service runs as `NT SERVICE\ragon-node`. A service account does not see a
  distribution that another user imported. Each variant here therefore imports its own
  distribution as its own account; the import has to happen under the service account.
- **The one-shot start.** `wsl -d Ragon --exec /usr/bin/true` returns at once, and WSL stops an
  idle distribution after a timeout. The +20/+60/+180 s listings in the owner's run show
  whether that happens without a keep-alive. The variants keep the distribution up with a
  long-running child process, which is what the node service would have to do too.
- **Fallback limits.** An S4U task was refused. The fallback is a Password task, which stores
  the account's password with Task Scheduler, or a ServiceAccount task registered as SYSTEM.

## The owner's run (from 2026-12-17)

The scripts are on branch `rows/w2-sc1-wsl2-probe` (PR #341) until it lands. Run on the Windows box in an elevated PowerShell over ssh, from a folder holding
all four `sc1-*.ps1` scripts and `sc1-host.cs` from `scratch/sc1/`. Every stage can be previewed with
`-DryRun`. Use the 64-bit shell on an isolated probe box. The rehearsal ledger under ProgramData belongs to the older harness and is never imported. Evidence goes to `%ProgramFiles%\RagonSc1-evidence`. The run takes three restarts (two for the probe, one to free the probe profiles), four with `-DisableWsl`.

| Stage | Command | Then |
| --- | --- | --- |
| 1 | `.\sc1-owner.ps1 -Stage 1`: snapshot, enable the two features | `Restart-Computer -Force` |
| 2 | `.\sc1-owner.ps1 -Stage 2`: remove leftover probe profiles, install or update WSL, set up the variants with `-Payload wsl`, start them, wait 4 minutes, check | end the ssh session, wait 5 minutes |
| 3 | `.\sc1-owner.ps1 -Stage 3`: check after sign-out, `wsl --shutdown` and restart (`cycle`), check again, arm the service and startup-task variants for boot | restart with nobody signed in, wait 10 minutes, ssh in |
| 4 | `.\sc1-owner.ps1 -Stage 4`: wait until 5 minutes of uptime, record who is signed in, the boot evidence, a summary, cleanup | `Restart-Computer -Force`, which frees the profiles the boot variants held |
| 5 | `.\sc1-owner.ps1 -Stage 5`: remove leftover probe profiles, snapshot diff against stage 1. Add `-DisableWsl` if the box should not keep WSL. | copy the evidence back and scrub it; after `-DisableWsl`, `Restart-Computer -Force` |

How the harness keeps to what it made, and what it records:

- **Ownership.** `setup` writes a ledger (`%ProgramFiles%\RagonSc1-ledger.txt`, outside the
  base folder) with every user (and its SID), service, task, distribution and folder it created.
  It refuses to start when a user, service, task, distribution or the base folder of the same
  name exists and the ledger does not list it, and it never resets an unlisted account's
  password. `cleanup` removes only ledger items, after checking the user's SID, the host binary
  of a service or task, and a profile's SID and folder name; a mismatch stops it. With no
  ledger it removes nothing. Profiles are matched by the SID of a user the run deleted, never by
  a path substring.
- **Previews.** `-DryRun` writes its evidence to `RagonSc1-evidence\dryrun-<UTC time>`, never to
  the live file names; a real run that finds an earlier file of its name moves it aside to
  `<name>.<UTC time>.prev.txt`.
- **Failures stop the run.** A failed step or a native command with a non-zero exit stops the
  phase with exit 1, and `sc1-owner.ps1` stops the stage when a child exits non-zero. The
  variants `task-s4u` and `task-virtual` may be refused by Windows; that is recorded as an
  `OUTCOME <variant> refused ...` line (and `start-skipped`), not hidden. Every other
  `failed`, `refused` or `start-skipped` outcome stops the phase at its end.
- **Boot evidence is fresh evidence.** `afterboot` prints one `VERDICT <variant> PASS|FAIL|UNKNOWN` line
  per variant. PASS needs an identity file (user and session) and a heartbeat written after this
  boot, a heartbeat at most 60 s old, and at least two `distro-alive` lines stamped after the
  boot with a rising distro uptime. The host must start within five minutes of a boot after arming. A PASS also requires continuous Security log coverage from boot to launch, successful logon auditing without per-user overrides and a matching current WSL2 registration under the recorded SID. An unreadable, interrupted, or oversized history yields UNKNOWN. The boot set includes both services and their same-account startup tasks. `task-user` is a separate diagnostic.

How to read the result (from `4-summary.txt` and `4-afterboot.txt`; a variant counts only with
`VERDICT ... PASS`):

| After the boot with nobody signed in | W4 |
| --- | --- |
| `svc-virtual` has `VERDICT ... PASS` | **Yes.** The node's own virtual-account service can hold the distribution, provided it imports the distribution and keeps it alive itself. |
| `svc-virtual` has no PASS, `svc-user` has | Yes, but only under a local user service account; SC4 needs that account. |
| A service fails and its matching `task-svc` or `task-virtual` passes | The same-account startup-task fallback works for that service identity. |
| Audit or registration evidence is unknown | W4 remains open. Repeat with complete evidence. |
| None of them | **BLOCKED**, with the variants' `payload.log` as evidence. |

## Later rows

- **SC1b, the boot half:** the owner's run above, with the readout filled in.
- **SC1c, SC4's import and start:** if W4 is yes, change SC4 so the service account imports
  `Ragon` and keeps it running (no one-shot start), and test that path itself.
