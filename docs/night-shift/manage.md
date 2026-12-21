# Manage Night Shift

Keep the run directory small and find out why a night did not do what you expected.

## Tidying up

```bash
ragon-admin night archive              # move runs older than four weeks away; branches stay
ragon-admin night archive --weeks 8
```

## Troubleshooting

- **Nothing ran.** `ragon-admin night status` shows the timer and the queue. A task that was queued
  after the window opened waits for the next night.
- **"The model is busy".** A benchmark or an open session holds it; see *What stops a night*.
- **A task failed in the sandbox.** Run from the timer, the sandbox needs the AppArmor profile that
  `ragon-admin host setup` installs.
- **`apply` refuses.** Your checkout has changes that conflict; commit or stash them and try again.
- **Fewer attempts than expected.** The window was too short; the task's `Best of` line in the report says so, for example `2 of 3 attempts ran (...)`.
