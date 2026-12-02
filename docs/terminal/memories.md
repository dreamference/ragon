# Memories

Ragon remembers useful facts from your past conversations, on this machine only, and brings them into new ones. It is on by default.

## What it does

- After a conversation has been idle for some hours, Ragon summarises it in the background with the model your node serves, and folds the summaries into a short memory.
- A new conversation starts with that memory, so you do not repeat yourself: a person's name, how you like answers written, the way a project is built.
- The agent can also look a memory up, search the memories and save one in the middle of a conversation. Say "remember ..." for a fact that must stick: casual remarks are not always kept.

Nothing leaves your machine. The summaries are written by your own model, and the files are in `~/.ragon/memories/`. Each account on a node has its own, and two accounts never share them.

## Cost

It runs in the background and never holds up an answer, but it shares your model server while it runs: a few thousand tokens per conversation summarised, and a consolidation of a few minutes at most once in six hours. After an update, only conversations from the last ten days are read.

## Not for scripts

`ragon exec` and `ragon review` run without memories: a script, a Night Shift task or a benchmark run never sees what another one learned, and leaves nothing behind. `DREAMFERENCE_RAGON_MEMORIES=1` turns them on for one run.

## Turning it off or deleting it

- In the app: Settings › Memories. In the terminal: `/memories`.
- For good: `ragon_memories = false` in the Dreamference config file, or `[features] memories = false` in `~/.ragon/config.toml`.
- Delete everything: remove `~/.ragon/memories/` (Settings › Memories › Delete does the same).
