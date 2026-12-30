# Changing models

You can switch your node to another model with three commands. Most people never need to: the default is the one Ragon is tested with.

These commands are for a Linux node, where `ragon-admin` manages the model server.

## Before you switch

Run `ragon-admin model list` to see the aliases, and compare the memory each model needs in the
[table of models](overview.md#available-models) with what your machine has. Models marked as candidates are still being
tested.

A new model is a large download. To fetch it while the current model keeps running:

```bash
ragon-admin model download --model <alias>
```

## Switch

Stopping the server ends the answers it is writing, for everyone who uses the node. Then, on the node:

```bash
ragon-admin main-model set <alias>                     # pick the main model
ragon-admin server stop && ragon-admin server start   # restart with the new choice
```

`main-model set` saves the choice, so it also holds after a restart of the machine. It accepts an alias
from the list or a Hugging Face repository ID, and refuses diffusion models. The running server keeps its model until you restart it.

The terminal agent needs no change: it asks the server which model it serves each time it starts.
Image search does need a restart: `ragon-admin images start` (`main-model set` reminds you).

## Check the new model

```bash
ragon-admin status               # what is running
ragon-admin main-model inspect   # runs sample prompts and reports how the model was launched
```

## If it does not start

If the start fails because memory is short, close other large programs and start it again. `ragon-admin server logs`
shows what the server said. The [model troubleshooting table](overview.md#troubleshooting) explains the
common messages.

To go back, set the default again and restart:

```bash
ragon-admin main-model set qwen3.8-27b-nvfp4-dflash2
ragon-admin server stop && ragon-admin server start
```
