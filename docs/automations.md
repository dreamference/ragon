# Scheduled automations

An automation is a task Ragon runs for you on a schedule: a prompt, a project, and a rule for when. It runs unattended, in its own working copy, and its result waits in the **Scheduled** view for you to read. Automations made in Codex run in Ragon too.

## Create one

In the desktop app, open **Scheduled** and add an automation: a name, the projects it works on, the schedule, and the prompt. From the terminal:

```bash
ragon automations add --name "Weekly tests" \
  --rrule "FREQ=WEEKLY;BYDAY=MO;BYHOUR=9;BYMINUTE=0" \
  --cwd ~/code/my-project --worktree \
  --prompt "Run the test suite and fix any failure you find in a small commit"
```

- `--cwd` repeats for up to ten projects; each project gets its own run in turn.
- `--worktree` runs in a fresh Git worktree on a new branch, so your checkout is not touched. `--local` runs in the project itself. A folder that is not a Git repository always runs locally.
- `--prompt-file <path>` reads a long prompt from a file instead.
- `--model` and `--effort` pick the model and reasoning effort; without them the node's default model runs it. A model the node does not serve runs on the default, and the run record says so.
- `--notify findings|always|never` sets when a notification is sent. `--paused` creates it paused.
- `--max-minutes` (1 to 90, default 30) stops a run that takes too long.

Schedules are written as RRULEs: `FREQ` of `MINUTELY`, `HOURLY`, `DAILY`, `WEEKLY`, `MONTHLY` or `YEARLY`, with the usual `BY*` parts. A heartbeat, which posts into a chat, is at least 5 minutes apart.

## Manage them

| Command | What it does |
| --- | --- |
| `ragon automations list` | Every automation: active, paused, invalid or foreign (owned by another machine), with its next due time |
| `ragon automations show <id>` | The definition, its settings, the next runs and the recent history |
| `ragon automations edit <id>` | Opens the TOML in `$VISUAL` or `$EDITOR` and checks it when you close |
| `ragon automations pause <id>` / `resume <id>` | Stops or restarts scheduling. Resuming does not run the times you missed |
| `ragon automations run <id>` | Runs it now, once |
| `ragon automations rm <id>` | Moves it to `~/.ragon/automations-trash/`, kept 30 days |
| `ragon automations import` | Copies your Codex automations in, see below |
| `ragon automations doctor` | Says whether the scheduler has ticked recently, lists invalid files and what would block a run |

Add `--json` to any of them for a script.

Everything is also in the **Scheduled** view. Its inbox holds the runs that have findings, with an unread dot; a run with nothing to report is archived at once and sits in **All runs**. From a run you can:

- **Apply** — write its changes into the project as uncommitted changes, for you to review and commit. Nothing is committed for you.
- **Discard** — remove the run's worktree and branch. A snapshot is taken first.
- **Pin**, **archive**, **mark read**, or **archive all read**.

Run records are kept 90 days; pinned ones stay.

## Import from Codex

`ragon automations import` copies the automations in `~/.codex/automations` into Ragon. Your originals are not changed. Every imported automation arrives **PAUSED**: read it, then resume it. Nothing you imported runs before you do.

## What a run may do

A run has the permissions your default already gives you, not more. Ragon shows the resolved permissions when you create an automation and in its form. If your default is full access, unattended runs have full access too, and Ragon says so on the create card.

Codex's advice for unattended runs is `workspace-write`, which lets a run change files in its project and nothing outside it. Ragon does not narrow or widen that for you; if a run needs more, change its permissions deliberately.

A run waits for an approval only if your requirements forbid "never" as an approval setting. Such an approval is answered in the run's thread in the desktop app; the phone is told but cannot answer it yet.

## Airgapped

At `/airgapped on`, a run's sandbox has no network. A run whose default is full access is skipped and the run record says why. A run that needs a connection (a web search, an app) still runs, but those calls fail and the run notes it. The scheduler sends no notifications while the level is `on`.

## Phone

Send these from a messenger bridge that is switched on (see [Messengers](apps/messengers/overview.md)):

- `/auto list` — the automations, with their state
- `/auto show <id>`, `/auto pause <id>`, `/auto resume <id>`, `/auto run <id>`

When Ragon asks to run something from the phone, reply `YES` to allow it or `NO` to refuse. Anything you do not confirm is not run.

## Night Shift

Night Shift is now one kind of automation, so its results appear in the same **Scheduled** inbox, marked "Night Shift". What you type does not change: `/night add` and `ragon night apply` work as before.

To move your existing Night Shift timer and repeating templates into automations:

```bash
ragon-admin night migrate          # convert them; your originals are kept
ragon-admin night migrate --undo   # put everything back as it was
```

`--undo` is lossless. It refuses to run while a night is running; wait for the night to finish, then try again.

## When a run does not happen

- **The machine was off.** A standalone automation runs once when the machine is back, if it is less than 12 hours late (or one period, if that is shorter). Older misses are recorded as `missed`.
- **Something else is using the GPU or a benchmark is running.** The run is skipped with "benchmark running" and caught up after it.
- **The model server is down.** Ragon tries again every 5 minutes for up to 30 minutes, then skips with "model down".
- **The project is gone.** The run is skipped with "project not found".
- **Three skips in a row** put one item in the inbox so you know.

Every skip is written down with its reason, in the run's history.

`ragon automations doctor` is the first thing to run when nothing seems to happen.
