# Changing models

```bash
ragon-admin main-model set <alias>                     # pick the main model
ragon-admin model download --model <alias>             # fetch weights ahead of time
ragon-admin server stop && ragon-admin server start   # restart with the new choice
```

The terminal agent needs no change: it asks the server which model it serves each time it starts.
Image search names the served model when it starts, so `ragon-admin images start` again after a
change (`main-model set` reminds you when it runs).

`ragon-admin main-model inspect` runs sample prompts against the running model and reports how it
was launched.
