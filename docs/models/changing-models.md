# Changing models

You can switch your node to another model with three commands. Most people never need to: the default is the one Ragon is tested with.

On the node:

```bash
ragon-admin main-model set <alias>                     # pick the main model
ragon-admin server stop && ragon-admin server start   # restart with the new choice
```

`ragon-admin model list` shows the aliases ([Models](overview.md)). To download the files ahead of
time, run `ragon-admin model download --model <alias>`.

The terminal agent needs no change: it asks the server which model it serves each time it starts.
Image search does need a restart: `ragon-admin images start` (`main-model set` reminds you).

To check the running model, `ragon-admin main-model inspect` runs sample prompts and reports how it
was launched.
