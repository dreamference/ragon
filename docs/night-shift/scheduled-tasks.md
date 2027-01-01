# Scheduled tasks

Run a prompt on a calendar, such as a dependency check every Monday, and read the results in one
**Scheduled** inbox. Automations created in Codex run in Ragon too. Scheduled tasks run on Linux,
[on a Mac](#on-a-mac) and [on Windows](#on-windows).

## Create one

```bash
ragon web start
ragon automations add --name "Monday check" --cwd ~/code/shop \
  --rrule "FREQ=WEEKLY;BYDAY=MO;BYHOUR=9;BYMINUTE=0" \
  --prompt "Check for outdated dependencies and list what is safe to update"
ragon automations list
```

The calendar is written as an `RRULE`, the format calendar applications use (`MINUTELY`, `HOURLY`,
`DAILY`, `WEEKLY`, `MONTHLY` or `YEARLY`, with the usual `BY*` parts; heartbeats fire at least
5 minutes apart). Each run works in a fresh git worktree, so your checkout is not touched. Add
`--local` to work in the folder itself; a folder that is not a git repository always runs locally.

- `--cwd` repeats for up to ten projects; each project gets its own run in turn.
- `--prompt-file <path>` reads a long prompt from a file instead of `--prompt`.
- `--model` and `--effort` pick the model and reasoning effort; without them the node's default
  model runs it.
- `--notify findings|always|never` sets when a notification is sent, and `--paused` creates the
  automation paused.
- A run stops after 30 minutes; `--max-minutes` sets 1 to 90.

In the desktop app, **Scheduled** in the sidebar shows the same tasks and their results once you
[switch automations on](../apps/desktop/automations.md).

Scheduled tasks cannot open web pages unless
[you allow it](../apps/desktop/browser.md#let-scheduled-tasks-read-web-pages).

## Manage them

```bash
ragon automations show <id>     # settings, next runs and history
ragon automations edit <id>     # open the TOML in $VISUAL or $EDITOR and validate on close
ragon automations run <id>      # run it now
ragon automations pause <id>
ragon automations resume <id>   # restarts scheduling without catching up missed times
ragon automations rm <id>       # kept in ~/.ragon/automations-trash/ for 30 days
ragon automations import        # copy ~/.codex/automations in as PAUSED
ragon automations doctor        # last scheduler tick, invalid files and blockers
```

Add `--json` to `add`, `list`, `show`, `pause`, `resume`, `run`, `rm`, `import` or `doctor` for scripts.

`ragon automations import` copies your automations from `~/.codex/automations` (or `--from <dir>`)
without changing the originals. Every imported automation arrives **PAUSED**: read it first, then
resume it when you want it to run.

Tasks fire while `ragon web` is running. Without it, run `ragon automations serve`.

On Linux, `ragon automations enable` keeps that loop running as a user service; `--dry-run` shows
what it would write and run. It is off until `config.toml` has `automations_wave2 = true` under
`[features]`.

## On a Mac

The Mac web scheduler setup below requires signing in to the desktop app with an
account that this machine's Ragon web server serves.
A [standalone Mac node](../nodes/mac.md#mac-node-limitations) keeps no accounts, so you
cannot save an automation from the desktop app through this setup on that node.
A Mac node in a cluster also refuses the desktop app's sign-in. In that case,
use the primary's web UI.

Start the web server once; macOS then starts it again each time you log in:

```bash
ragon web start
```

Then make the task in the desktop app. While the web server does not run, the app does not save a new
task and says why. On a Mac that is a node, the node's own page may hold the port: the command then
names another one to use. The `ragon automations` commands other than `serve` are on Linux only.

- Tasks run as you, never as an administrator, and only while you are logged in.
- A task that came due while the Mac slept runs once after it wakes, unless it is too late by then.
- A run has the limits it has on Linux: 8 GB of memory, a number of processes and its minutes. macOS
  has no fixed share of the processor for a program, so a run gets a low priority instead. The limits
  are checked once a second, and a program that detached itself from the run in between can stay behind.

## On Windows

Start the web server once, in a PowerShell window of your own; Windows then starts it again each time
you sign in:

```powershell
ragon web start
```

Then make the task in the desktop app. Tasks run only in the elevated Windows sandbox, which the
installer sets up when you accept its Administrator prompt. Without it, or while the web server does
not run, the app does not save a new task and says why.

- Tasks run as you, never as an administrator, and only while you are signed in.
- A task that came due while the PC slept runs once after it wakes, unless it is too late by then.
- A run has the limits it has on Linux: 8 GB of memory, four processors' worth of time, a number of
  processes and its minutes.
- `ragon web stop` stops the web server and its start at your sign-in. `ragon web start` over SSH
  starts it until the PC restarts, and again when you next sign in at the PC. With `CODEX_HOME` set
  to another folder than your own `.ragon`, both leave the start at your sign-in as it is.
- The `ragon automations` commands other than `serve` are on Linux only.

## What a run may do

A run uses the permissions your default already gives you, not more. Codex's recommended setting
for unattended work is `workspace-write`, which lets a run edit files in its project and nothing
outside it; if your default is full access, unattended runs have full access too and the create
form says so.

At `/airgapped` `on`, a run's sandbox has no network. A run whose default is full access is skipped
and the run record says why; a run that tries a web search or external connection notes the failure
in its output; and the scheduler sends no notifications while `/airgapped` is `on`.

## Get results on your phone

Results stay in **Scheduled** unless you turn phone messages on for a task. Pair a phone with
[Telegram, Signal or another messenger](../apps/messengers/overview.md) first, then add this line to
`~/.ragon/ragon-automations/<id>/ragon.toml`, above any line that starts with `[`:

```toml
bridge = true
```

`ragon automations list` shows the id. A message has the task's title, its project, how the run ended
and the number of changed files, never the answer or file contents. Nothing is sent while
`/airgapped` is on. Remove the line to stop the messages.

From a paired messenger bridge you can also manage automations directly:

- `/auto list` — list automations and their state
- `/auto show <id>`, `/auto pause <id>`, `/auto resume <id>`, `/auto run <id>`

When Ragon asks to confirm an action from the phone, reply `YES` to allow it or `NO` to refuse.

For work that should only happen while you sleep, use [Night Shift](overview.md). If you set up Night
Shift repeats before and want to see them in Scheduled, convert them and undo losslessly at any
time when a night is not running:

```bash
ragon-admin night migrate
ragon-admin night migrate --undo
```

## When a run does not happen

- **The machine was off.** A standalone automation catches up once when the machine returns if it
  is less than 12 hours late (or one period, if shorter); older misses are recorded as `missed`.
- **A benchmark or GPU job is running.** A standalone run waits with the inbox note
  "held back by a benchmark; it runs after the benchmark ends" and starts once it finishes (a
  manual `run` that starts a model turn is skipped with "benchmark running: run now refused"). Running a Night Shift template manually just queues a task and is allowed.
- **The model server is down.** Ragon retries every 5 minutes for up to 30 minutes, then skips with
  "model down".
- **The project folder is gone.** The run is skipped with "project not found".

Every skip is recorded in the run's history, and three skips in a row put one item in the
**Scheduled** inbox so you know. Run `ragon automations doctor` first when nothing seems to fire.
