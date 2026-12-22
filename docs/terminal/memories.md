# Memories

Ragon can carry useful facts and preferences from past conversations into new sessions.

In an interactive session, tell Ragon what you want it to keep. For example:

> Remember that I prefer a short summary followed by the commands you ran.

Enter `/memories` in the terminal, or open **Settings → Memories** in the desktop app to manage the feature.

## When Ragon remembers

Interactive sessions use memories by default. Ragon uses the model on your node to summarize eligible past sessions in the background. This shares the model with your regular work.

Memories are stored with your session files in `~/.ragon/memories/` by default. Each account on a node has its own memories. Scripted and review sessions default to having memories off. An explicit setting can change that, so check the settings of any shared automation account.

## Turn memories off or delete them

Use the memory controls in the terminal or app. To disable memories for a single run in a POSIX shell:

```bash
DREAMFERENCE_RAGON_MEMORIES=0 ragon
```

Turning memories off leaves the saved memories on disk. Use the delete control in **Settings → Memories** to clear them.
