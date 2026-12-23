# Scheduled tasks

Run a prompt on a calendar, such as a dependency check every Monday, and read the results in one
**Scheduled** inbox. Scheduled tasks run on Linux.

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

In the [desktop app](../apps/desktop/use.md), **Scheduled** in the sidebar shows the same tasks and
their results.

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

For work that should only happen while you sleep, use [Night Shift](overview.md). If you set up Night
Shift repeats before and want to see them in Scheduled, run `ragon-admin night migrate`
(`--undo` reverses it).
