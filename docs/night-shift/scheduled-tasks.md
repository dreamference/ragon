# Scheduled tasks

Run a prompt on a calendar, such as a dependency check every Monday, and read the results in one
**Scheduled** inbox. Scheduled tasks run on Linux only: on a Mac or on Windows the desktop app does
not save a new one, and marks those already saved as not running.

## Create one

```bash
ragon web start
ragon automations add --name "Monday check" --cwd ~/code/shop \
  --rrule "FREQ=WEEKLY;BYDAY=MO;BYHOUR=9;BYMINUTE=0" \
  --prompt "Check for outdated dependencies and list what is safe to update"
ragon automations list
```

The calendar is written as an `RRULE`, the format calendar applications use. Each run works in a
fresh git worktree, so your checkout is not touched. Add `--local` to work in the folder itself.
A run stops after 30 minutes; `--max-minutes` sets 1 to 90.

In the desktop app, **Scheduled** in the sidebar shows the same tasks and their results once you
[switch automations on](../apps/desktop/automations.md).

Scheduled tasks cannot open web pages unless
[you allow it](../apps/desktop/browser.md#let-scheduled-tasks-read-web-pages).

## Manage them

```bash
ragon automations show <id>     # settings, next runs and history
ragon automations run <id>      # run it now
ragon automations pause <id>
ragon automations resume <id>
ragon automations rm <id>       # kept in the trash for 30 days
ragon automations doctor        # why nothing ran
```

Tasks fire while `ragon web` is running. Without it, run `ragon automations serve`.

On Linux, `ragon automations enable` keeps that loop running as a user service; `--dry-run` shows
what it would write and run. It is off until `config.toml` has `automations_wave2 = true` under
`[features]`.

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

For work that should only happen while you sleep, use [Night Shift](overview.md). If you set up Night
Shift repeats before and want to see them in Scheduled, run `ragon-admin night migrate`
(`--undo` reverses it).
