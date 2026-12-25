# Scheduled automations

Developer notes behind the Scheduled view, `ragon automations` and the `night` kind. Spec: `specs/DREAMFERENCE_RAGON_AUTOMATIONS.md`, whose §8 records the phases and §10 the work list. The user guides are [scheduled-tasks.md](../night-shift/scheduled-tasks.md) and [apps/desktop/automations.md](../apps/desktop/automations.md).

Automations are Codex's scheduled tasks, run by Ragon. The file format is upstream's, so an automation Codex made runs here unchanged; Ragon adds a sidecar for what the upstream file has no room for.

## Crate split

| Crate | Binary | Role |
| --- | --- | --- |
| `contracts/ragon-rs-automations` / `ragon-rs/automations` | (library) | The model (`ragon-rs-automations@1`): `definition.rs` (file model, round trip, limits, sidecar, run records), `engine.rs` (RRULE parser, due times), `lib.rs` (`AutomationStore`) |
| `ragon-rs/automations-sched` | (library, run by `ragon web` and `ragon automations serve`) | The scheduler: `engine.rs` (`Scheduler::tick`), `api.rs` (the `/api/automations/*` handlers, independent of the web framework), `host.rs` (locks, model health check, child runs), `place.rs`, `serve.rs`, `service.rs` |
| `ragon-rs/automations-runner` | `ragon-automations` `run-one` | One run of one standalone automation over `ragon app-server`: `worktree.rs`, `limits.rs`, `appserver.rs`, `permissions.rs`, `env.rs`, `turn_clock.rs`, `desk.rs`, `browser_report.rs`, `run.rs` |
| `ragon-rs/automations-cli` | `ragon-automations` | The CLI: `list`, `show`, `add`, `edit`, `pause`, `resume`, `run`, `rm`, `import`, `doctor`, `enable`, `serve`, `run-one` (`args.rs`, `commands.rs`, `doctor.rs`, `enable.rs`, `remote.rs`) |

`ragon automations …` is a launcher subcommand (`ragon-rs/src/automations.rs`, its `USAGE` text is the reference). It resolves `ragon-automations` beside `ragon`, or under `~/.local/share/dreamference/ragon/bin`, and forwards to it. Like Night Shift, `ragon automations enable` installs a user service on Linux (and a LaunchAgent on macOS, behind `[features] automations_wave2`) for machines without `ragon web`.

## The file, and the sidecar

- **Upstream's file** is `$CODEX_HOME/automations/<id>/automation.toml`, with `memory.md` beside it. Ragon reads and writes it with the same keys as upstream; a field Ragon does not know is kept on a rewrite.
- **Ragon's sidecar** is `ragon.toml` in the automation's sidecar directory. It holds what upstream has no key for: `kind` (`cron`, `heartbeat` or `night`), the `role` of a `night` window, `notify`, `bridge`, `catch_up`, `catch_up_hours`, `max_minutes`, the working copy (`local` or `worktree`) and the node that owns the run.
- **The scheduler's state** is `scheduler.json` under the sidecars root: the last tick and the due times already fired, so a scheduled time never fires twice (the clock can jump back, and DST has a repeated hour).
- **Limits** (`definition.rs`): schema version 1; an id up to 128 characters; a standalone prompt up to 32 000 characters; a heartbeat's envelope up to 3 600 characters; up to 10 projects per automation; `max_minutes` 1 to 90, default 30; a memory file over 64 KiB draws a warning.
- **Removing** moves the automation and its sidecar to `$CODEX_HOME/automations-trash/` for 30 days (`ragon automations rm`).
- **Round trip** is tested against the shared vectors in `ragon-rs/vectors/automations/` (`automation.toml`, `heartbeat_automation.toml`, `keys.json`) and the schedule vectors. Change a vector only together with the spec's §6.1 table.

## RRULE engine and the heartbeat floor

- The engine (`automations/src/engine.rs`) reads the RRULE subset upstream writes: `FREQ` of `MINUTELY`, `HOURLY`, `DAILY`, `WEEKLY`, `MONTHLY` or `YEARLY`, with the `BY*` and `INTERVAL` parts those use. A numeric `BYDAY` ordinal is refused unless the frequency is `MONTHLY` or `YEARLY`; a missing `FREQ` is an error.
- **Heartbeats have a floor of 5 minutes** (`DEFAULT_HEARTBEAT_FLOOR_MINUTES`, applied as the minimum for `kind = heartbeat` in `automations-cli/src/commands.rs`), so a heartbeat cannot make the scheduler busy. Same-machine chat heartbeat dispatch is gated on `[features] chat_heartbeats`.
- The scheduler does not compute due times from the clock alone: `Scheduler::tick` takes the runs due since the last tick, so a sleeping or restarted machine sees every missed time and decides about each one (below).

## Admission, catch-up and owner isolation

`Scheduler::tick` (`automations-sched/src/engine.rs`) applies one rule per case; the table is §4.5 of the spec, and the code follows it:

- **Owner.** A run happens on the machine that owns the automation (or asks the primary on a paired client node). Actions on another machine's automation are forwarded to that machine's `/api/automations` by `automations-cli/src/remote.rs`.
- **Catch-up.** A due time more than `ON_TIME_GRACE_MS` (2 minutes) behind the clock is a catch-up, not an on-time firing (`engine.rs`). A standalone automation runs once if it is less than `catch_up_hours` late (12 by default); several missed times give one run; older ones are recorded as `missed`. A heartbeat skips a missed time and fires the next one.
- **Job cap.** `MAX_ACTIVE_STANDALONE` is 50 and `MAX_ACTIVE_HEARTBEATS` is 20 (`api.rs`). Runs at once on a node: the model server's session pool minus two sessions kept for people, or `[automations] max_parallel` (1 or 2) on an engine that reports no pool (SGLang, vLLM, llama.cpp, Ollama, LM Studio) or whose pool may not be asked (a server inside the VPN, or one that answers 401 or 403 without a token). A run waits up to 30 minutes in a FIFO queue, then is skipped with "node busy"; when the engine does not say its pool, or has no session beyond the two, the reason and an inbox note after five minutes say that instead.
- **Busy machine.** A benchmark, a `ragon-swe-*` unit or the GPU lock (`~/.ragon-gpu.lock`) skips the run with "benchmark running" and catches up after it.
- **Model down.** A failed health check of the model server retries every 5 minutes for up to 30 minutes (`MODEL_WINDOW_MS`), then skips with "model down".
- **Paused** automations are not scheduled at all, and resuming does not catch up.
- **Skips are run records.** Three skips in a row raise one inbox item.
- **The reports endpoint** caps a report at `REPORT_CHARS` (3 500) for the phone bridges, each free text of the desktop app's own reports at `REPORT_FIELD_CHARS` (4 000) and one answer to a bridge at 1 MB. A bridge is handed only what the store's report index (`ragon-rs/automations/src/report_index.rs`) lists: results saved with `report_eligible`, that is finished with `/airgapped` off from start to end, in the order they were saved. An index or a listed record that cannot be verified gives 503 and no reports; results from before the index stay local.

## A run

`automations-runner` runs one standalone automation as `ragon-automations run-one <run id>`, in this order (`run.rs`, the steps of spec §4.4):

1. **Working copy** (`worktree.rs`): the project itself (`local`), or `git worktree add <session-worktrees>/<run> -b automation/<id>/<run> HEAD` (`worktree`). A project that is not a Git repository always runs locally; a missing project is skipped with "project not found".
2. **Process limits** (`limits.rs`): a `systemd-run --user --scope` with `MemoryMax=8G`, `MemorySwapMax=0`, `CPUQuota=400%`, `TasksMax=4096` and `RuntimeMaxSec=<max_minutes>`, the same numbers as Night Shift's task scope.
3. **Protocol** (`appserver.rs`): JSON-RPC over stdio to `ragon app-server`, the app's own server, so a run sees the same thread and tool surface as a window (including the self-only `automation_update` dynamic tool, which refuses permission changes).
4. **Permissions** (`permissions.rs`): upstream's unattended permissions are used as written. The runner never computes its own sandbox policy; a run whose default is full access is refused at `/airgapped on`.
5. **Environment** (`env.rs`): the run's variables, including the `/airgapped` level it inherits.
6. **Record and findings**: a run record in state `starting`, then the final message, the worktree's diff and the branch; a run with no findings is archived at once. Run records are kept 90 days, pinned ones for good. At most 15 worktrees are kept.

## Apply, discard and snapshots

- **Apply** writes the worktree's changes into the project as uncommitted changes, the same operation as `ragon night apply` (all or nothing).
- **Discard** removes the worktree and its branch, after a snapshot. `snapshot()` (`automations-runner/src/worktree.rs`) is `git status --porcelain` of the project, compared before and after a local run, so a `local` run that changed the project is visible in the record.
- Both go through `validate_run_paths` (`automations-sched/src/api.rs`), which checks a run's recorded paths before apply, discard and diff act on them.

## Night Shift as the `night` kind

Night Shift is one kind of automation, so one scheduler fires it and one inbox shows it. The kind lives in the sidecar (`kind = "night"`), because upstream's file knows only `cron` and `heartbeat`; upstream reads a `night` automation as an ordinary `cron` one.

- **The window** is one built-in automation, `night-shift`: an RRULE `FREQ=DAILY` at the window's start, with `role = "window"` and `window_end` in the sidecar. It is `ACTIVE` when Night Shift is enabled, `PAUSED` when not.
- **Tasks** become automations of the same kind, one per queued task; a best-of run records its sessions and syncs the archive and drop back to the run record (`night-shift/…`, Phase 8b).
- **`ragon-admin night migrate`** (`dreamference/night_shift/night_shift_migrate.py`) converts the timer and the repeating templates to automations, keeping the originals. **`--undo`** restores them losslessly and refuses while a night run holds `runner.lock`.
- A `night/<id>` branch is a managed branch: the scheduler checks the managed branch name, an absolute repository path and a hex base before it creates a Night worktree.

## Tests

- `ragon-rs/automations/` and `ragon-rs/automations-sched/` carry the unit tests for the RRULE vectors and the scheduler; `ragon-rs/automations-runner/tests/runner.rs` drives a run against a stub app-server transport (`spawn_stub`).
- `tests/test_night_shift_migrate.py` covers the `night migrate` round trip and `--undo`.
- The phone command parser is tested in `ragon-rs/signal/src/command.rs` and `ragon-rs/chat/src/hub.rs` (`/auto` and the `YES`/`NO` answers).
- Run only what a change touches. The full suite is the land queue's job.
