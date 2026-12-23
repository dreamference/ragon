# Night Shift

Night Shift works through tasks you queue during the day while the model is otherwise idle. Each task
runs in its own git branch and worktree; **nothing is merged, pushed or rebased**. In the morning you
read a report and bring back the changes you want.

<!-- video: placeholder for the Night Shift walkthrough (added by the site page) -->

## Turn it on

```bash
ragon-admin night enable                       # install the timer; window 01:00-07:00 by default
ragon-admin night enable --window 23:00-06:00  # another window (HH:MM-HH:MM)
ragon-admin night status                       # the timer, the window and every repository's queue
ragon-admin night disable                      # remove the timer
```

The timer runs `ragon-admin night run`, which works through the queue until the window ends. You can
start it by hand any time; it ends at the window's end too.

## What stops a night

- The **window** ends. An attempt after the first does not start when less of the window is left than
  the longest attempt took, and the report says when fewer attempts ran.
- An open `ragon` session or an outside request to the model: Night Shift gives way to you.
- A running benchmark holds the model. `ragon-admin night pause` (one hour; `--for 2h` for longer)
  lets you work meanwhile, and `ragon-admin night resume` hands it back.
- A task's own time limit, or its tests failing in every attempt, fails that task and the run goes on
  to the next.

Night Shift never starts or loads the model server.

## Scheduled Automations

Night Shift shares one scheduler and **Scheduled** inbox with `ragon automations`: recurring tasks use RFC 5545 `RRULE` rules, and Night Shift tasks run as the `night` automation kind inside the overnight window. Existing Night Shift timers and `night every` templates keep working; convert them into scheduled automations when ready (and revert with `--undo` if needed):

In this release, scheduled automations run on Linux only: on Mac and Windows the desktop app saves an automation, but it does not run. A fix is planned for 0.9.12.

```bash
ragon-admin night migrate
ragon-admin night migrate --undo
```

## Next steps

- [Queue tasks](queue-tasks.md): add work for tonight.
- [The morning report](morning-report.md): read the results and keep what you want.
- [Manage Night Shift](manage.md): tidying up and troubleshooting.
