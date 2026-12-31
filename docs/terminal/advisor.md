# Advisor

The advisor is a second, larger model that you can ask for advice when a task is stuck. It runs on two nodes of your own, with one half of the model on each. Nothing about your sessions changes until you set one up.

## Where it runs

| Machines | In Ragon 0.9.12 |
| --- | --- |
| Two DGX Spark | Yes: see [Set it up on two DGX Spark](#set-up). |
| Three Macs | Preview: see [Advisor on three Macs](advisor-three-macs.md). |
| Windows | Not yet. The advisor for Windows comes in Ragon 0.9.13. Until then `ragon-admin advisor` on a Windows node says so and changes nothing. |

## What it needs on DGX Spark

- Two DGX Spark-class nodes on the same network, [paired with each other](../nodes/connect.md).
- About 204 GB of free disk space on each node. Each node keeps all of the model's files, because every file holds parts of both halves.
- A fast network link between the two nodes.

While an advisor is set up, it may use nearly all of each node's memory, and those machines serve the advisor only: the normal model server, search, image search, speech-to-text, mail, the code forge and the desktop session are off there until you remove the advisor.

## Set it up on two DGX Spark {#set-up}

The advisor's engine program, `ragon-glm53-pair`, comes with the release: the installer puts it on every DGX Spark node, and on no other machine. Run setup on both nodes, with the name of the other one:

```bash
ragon-admin advisor setup --half 0 --peer spark-2   # on the first node
ragon-admin advisor setup --half 1 --peer spark-1   # on the second node
```

Each command downloads the model, checks it and starts its half. `ragon-admin advisor status` then says whether the two answer.

- **A node updated from Ragon 0.9.11** gets the program at the second `ragon update`, because the updater of 0.9.11 does not know it yet, or at once from [the installer](../get-started/installation.md#updating-a-release). Until then, setup says that the Advisor is not available on this box and changes nothing.
- **After an update that brings another build of the program**, run setup again on both nodes: the two halves must run the same one. `ragon-admin advisor status` tells you when that is needed.

## Ask for advice

Without an advisor set up, `ragon advise` has nobody to ask. When there is one, you ask one question about the project in the current folder:

```bash
ragon advise "Why does this test still fail?"
```

To see which advisor node is found and at what level, run `ragon advise --status`.

## When a session asks on its own

Sessions ask the advisor on their own only after it is set up on the machine they run on, or on a pair of machines in the cluster of the primary they use. Until then a consultation happens only when you ask for it.

Once it is set up, a line at the start of each new session on that machine names the advisor. A session never waits for a search of the network when it starts. An advisor that you set up while a session is open is asked from the next session on. A session asks it at two moments:

- The same command has failed three times. If it still fails after the advice, the session asks once more and then tells you what was tried.
- The session is about to stop, files have changed, and a test ran or the last message reads as finished. The advisor can send the session back to work once.

While a session in the terminal waits for the advisor, its status line begins with “Alt+S to skip”. Press `Alt+S` and the session goes on at once without the advice. Other sessions that wait for the advisor go on waiting. The key is not offered in a session on another machine (`--remote`), or in the desktop and web windows.

To change this for every session, set the level in `~/.config/dreamference/config.toml`. `node` names the paired node that `ragon advise --status` looks for first; a session still asks only the advisor set up on its machine or in its primary's cluster. Give each advisor node its own name: when two of them share the name you set, neither is asked.

```toml
[advisor]
level = "verdict"
node = "spark-2"
```

A `dreamference.toml` in a project can lower the level for that project, but cannot raise it above yours.

For one session, set the environment variable `RAGON_ADVISOR_LEVEL` before you start `ragon`; it wins over the files, and an empty value counts as not set. The levels are:

| Value | What the session does |
| --- | --- |
| `auto` | Asks at both moments. This is the default. |
| `verdict` | Asks only before it stops. |
| `off` | Never asks on its own. `ragon advise` still works. |

A node that only announces an advisor on the network is never asked by a session, also when you have paired it. Of the two nodes, only the one that runs the first half (`--half 0`) has an address to ask on its own. Other machines ask through the primary of the cluster that both nodes belong to; they never connect to the advisor nodes. A session also does not ask on its own when you keep [hooks](hooks.md) in `~/.ragon/hooks.json`.

## What a consultation sends

A consultation you ask for sends your question, the folder's uncommitted changes (`git diff HEAD`) and its new files that Git does not track or ignore to the advisor node. The new files come from the whole repository, also when you ask in a subfolder. Long parts are cut short, and a binary or very large new file is only named.

A consultation the session starts sends more: your messages in the session, its steps with the output of its commands, a summary of the session, and the changes in the folder since the session's first steps, commits and new files included. Long parts are cut short.

The changes are the file contents as they stand in the diff, so anything secret in them is sent too, and so is anything secret in a message or a command's output. In a new file, what looks like a key, a password or a token is taken out first, but do not rely on it. A question you ask compares the folder with the current `HEAD`. A consultation the session starts can also send what was committed since the session started, so a commit does not keep a change from the advisor. Keep secrets out of the changes, the messages and the command output, and name new files that must stay here in `.gitignore` before you add them to Git: a file that is already added is sent with the other changes, and nothing is taken out of it. Set the level to `off`, or `RAGON_ADVISOR_LEVEL` to `off` for one session, when nothing should be sent on its own.

The advisor node is one of your own machines. Air gap limits a consultation to the paired node on your network. If the advisor cannot be reached when you ask, you get the reason and no advice.

## Limits

The advisor reads text only; it does not read images. It answers one request at a time, so a request can wait behind another. It does not replace your own review: read the changes and run the tests before you keep them.

The administrator commands are listed in the [administration reference](../reference/admin.md#ragon-admin-advisor).
