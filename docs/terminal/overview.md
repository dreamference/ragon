# Terminal agent

Use Ragon in your terminal to understand a project, fix problems and review changes with the model on your own Ragon node.

Open a project folder in your terminal and run:

```bash
ragon "Explain what this project does and how to run its tests. Leave the files as they are."
```

If this is your first session, follow the sign-in prompt for your node. Need to set up Ragon first? See [Installation](../get-started/installation.md) or [Connect from another computer](../nodes/connect.md).

## Make a change

Give Ragon a task and tell it how you want the result checked. For example, ask it to fix a failing test, run that test again and explain the change. Ragon edits your current checkout by default. Review the diff before you commit.

To pick up the most recent session from the same project, run:

```bash
ragon resume --last
```

## What you can do in a session

| I want to… | What to use |
|---|---|
| See what the agent is allowed to do | Enter `/permissions`. See [Privacy and security](../reference/privacy.md#the-agents-sandbox). |
| Work on a separate checkout | Enter `/worktree on` before starting a new session. See [Commands and flags](commands.md). |
| See how much of the context window I used | Enter `/usage`. |
| Keep a preference for next time | Ask Ragon to remember it. See [Memories](memories.md). |
| Find code or look up a local document | Ask in plain language. See [Code search](code-search.md) and [Your documents](../extend/documents.md). |
| Look something up online | Ask Ragon to search the web. See [Web and browser tools](web-search.md). |
| Create or edit an office file | See the bundled [document skills](../extend/documents.md#create-and-edit-office-files). |
| Run a task later | See [Night Shift](../night-shift/overview.md). |

## How Ragon connects

On a node, the terminal connects to the model on the same machine. On a client, it can find an advertised node on the local network. If the model is starting, Ragon waits and shows progress. Commands such as `ragon --help` and `ragon --version` work before the model is ready.

The model server answers ordinary `/v1/chat/completions` requests, so you can also point another tool at it by hand.

An exclusive benchmark can temporarily refuse other model requests. Follow the message Ragon shows, or ask the node administrator when it will be available.

## Network access

Enter `/airgapped` to see the current setting. You can block network access for commands in the agent's sandbox while keeping the connection to your model. [Privacy and security](../reference/privacy.md#air-gapped-sessions) explains what the setting covers.

Broader support for driving live sessions from other devices is coming. See [Away from home](../nodes/remote.md) to connect a client to your node today.

## More terminal help

- [Commands and flags](commands.md)
- [Run from a script or CI](scripts.md)
- [Configuration files](configuration.md)
- [Troubleshooting](troubleshooting.md)
