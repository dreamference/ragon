# Changing models

The node serves one main model. The registry lists every alias Ragon knows, with its size and the memory it needs:

```bash
ragon-admin model list
```

## Switch the main model

```bash
ragon-admin model download --model <alias>             # fetch weights ahead of time
ragon-admin main-model set <alias>                     # pick the main model
ragon-admin server stop && ragon-admin server start   # restart with the new choice
```

The first start loads the weights, which takes several minutes. The terminal agent needs no change: it asks the server which model it serves each time it starts. Image search names the served model when it starts, so run `ragon-admin images start` again after a change (`main-model set` reminds you when it runs).

## Check what is running

`ragon-admin main-model inspect` runs sample prompts against the running model and reports how it was launched.

## Before you switch

- **Memory.** Each alias lists the memory it needs in [Models](overview.md#the-registry); pick one that fits your node's tier ([System requirements](../get-started/system-requirements.md)).
- **Images.** Not every alias reads images; the registry column says which.
- **Engine.** The default engine is `ragon-serve`; `--engine sglang` selects the fallback ([Going back to SGLang](overview.md#going-back-to-sglang)).
- **Going back.** `ragon-admin main-model set` with the default alias restores the default model.
