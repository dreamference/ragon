# Manage Night Shift

These management commands work on Linux nodes only. For scheduled tasks on a Mac, see [On a Mac](scheduled-tasks.md#on-a-mac).

## Start a run now

```bash
ragon-admin night status    # the timer, the window and every repository's queue
ragon-admin night run       # work through the queue now, until the window ends
```

`ragon-admin night run --minutes 60` runs for an hour, whatever the window says.

## Tidy up

```bash
ragon-admin night archive              # move runs older than four weeks away; branches stay
ragon-admin night archive --weeks 8
```

## Troubleshooting

| What you see | What to do |
|---|---|
| Nothing ran | Check `ragon-admin night status`. The timer must be on, and `ragon web` must be running (`ragon web status`). |
| The report says a `ragon` session was open, or the model was in use | Night Shift waits for 10 idle minutes. Close sessions you no longer use. |
| Nothing runs after you log out | Allow your user to keep services running: `sudo loginctl enable-linger $USER` |
| A task failed in the sandbox | Run `ragon-admin host setup` once. |
| `apply` refuses | Your own changes conflict. Commit or stash them, then apply again. |
| Fewer attempts than expected | The window was too short. The report's `Best of` line says so. |
