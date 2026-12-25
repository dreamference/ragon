# Advisor (preview)

!!! warning "DGX Spark setup awaits the engine program"
    Setup on DGX Spark needs the advisor's engine program, `ragon-glm53-pair`, and releases do not include it yet. Without it, `ragon-admin advisor setup` says that the Advisor is not available on this box and changes nothing. Windows nodes use a separate engine and setup procedure below.

The advisor is a second, larger model that you can ask for advice when a task is stuck. It is planned to run on two nodes of your own, with one half of the model on each. It is a preview, and nothing about your sessions changes while no advisor exists.

## What it will need

- Two DGX Spark-class nodes on the same network, [paired with each other](../nodes/connect.md).
- About 204 GB of free disk space on each node. Each node keeps all of the model's files, because every file holds parts of both halves.
- A fast network link between the two nodes.

Two native Windows nodes can be the pair instead, as a preview of its own: see [Two Windows nodes](#two-windows-nodes-preview). A Windows node and a DGX Spark cannot share one advisor.

A larger set-up on three Macs has [a page of its own](advisor-three-macs.md).

While an advisor is set up, it may use nearly all of each node's memory, and those two nodes serve the advisor only: the normal model server, search, image search, speech-to-text, mail, the code forge and the desktop session are off there until you remove the advisor.

## Ask for advice

Without an advisor set up, `ragon advise` has nobody to ask. When there is one, you ask one question about the project in the current folder:

```bash
ragon advise "Why does this test still fail?"
```

To see which advisor node is found and at what level, run `ragon advise --status`.

## When a session asks on its own

Sessions ask the advisor on their own only after it is set up on the machine they run on, or on a pair of machines in the cluster of the primary they use. This release cannot set it up yet, so for now a consultation happens only when you ask for it.

Once it is set up, a line at the start of each new session on that machine names the advisor. A session never waits for a search of the network when it starts. An advisor that you set up while a session is open is asked from the next session on. A session asks it at two moments:

- The same command has failed three times. If it still fails after the advice, the session asks once more and then tells you what was tried.
- The session is about to stop, files have changed, and a test ran or the last message reads as finished. The advisor can send the session back to work once.

While a session in the terminal waits for the advisor, its status line begins with “Alt+S to skip”. Press `Alt+S` and the session goes on at once without the advice. The key is not offered in a session on another machine (`--remote`), or in the desktop and web windows.

To change this for every session, set the level in `~/.config/dreamference/config.toml`. `node` names the paired node that `ragon advise --status` looks for first; a session still asks only the advisor that was set up on its machine. Give each advisor node its own name: when two of them share the name you set, neither is asked.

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

## Two Windows nodes (preview)

The native Windows node includes `ragon-admin` and the runtime it needs. Setup also needs the node’s engine program, `ragon-advisor-packed.exe`. After installing the node, open a new PowerShell window as administrator on each computer.

Both computers need the native Ragon node, each paired with the other. The preview is off until you switch it on in `~/.config/dreamference/config.toml` on both:

```toml
[features]
advisor_windows_pair = true
```

### Disk space and time

Setup makes each computer's half of the model on that computer. It downloads the published model from Hugging Face one file at a time, checks each file, converts it and deletes it before the next. Each computer needs:

- **About 100 GB of free disk space.** Setup checks this first and stops when there is less. About 89 GB stay in use afterwards.
- **A download of 204 GB.** Both computers download all of it, because every file holds parts of both halves. That takes about 30 minutes at 1 Gbit/s and about 5 hours at 100 Mbit/s. The conversion comes on top: about 10 seconds for each of the 33 files on a fast Linux computer, so about 6 minutes in all. Only two files were timed, and none on Windows yet.

When setup is interrupted, start it again. It keeps the converted files that are complete and goes on with the next one. If a converted file is not exactly the expected one, setup stops and does not use it.

### Running the pair

Use the paired node names in place of `FIRST` and `SECOND`. Run these commands in order:

1. On the first computer, run `ragon-admin advisor setup --half 0 --peer SECOND`. It offers its half and exits when the other computer has no offer yet.
2. On the second computer, run `ragon-admin advisor setup --half 1 --peer FIRST`.
3. Repeat the first command on the first computer to finish the pair.

Each computer then runs its half, the program `ragon-advisor-packed.exe` of the node, as the Windows service `RagonAdvisor`, under an account of its own. The service starts only when you start it, also after a restart of the computer.

On the computer with the second half (`--half 1`), setup opens TCP port 7611 in the Windows firewall, so that the other computer can reach it. The rule `Ragon-Advisor-Link` allows incoming connections to `ragon-advisor-packed.exe` only, on private and domain networks, from any address there. The two halves recognize each other by their pairing keys. Setup says this before it opens the port, and `ragon-admin advisor remove` closes it again. The first half opens nothing.

`ragon-admin advisor status` has a line for each half, for example:

```text
Windows service: running.
Stage 0 on this box: loaded, but without the other half (the link was lost).
Stage 1 on SECOND: not connected.
Sessions can continue without advice.
```

When the other computer is off, restarts or loses the network, the session goes on. It shows “The advisor did not answer. Continuing without advice.” each time it wanted to ask. The first half connects again by itself.

With the switch off, nothing is installed, started or opened to the network, and the node refuses the other computer's requests. Switching the preview off does not stop a half that runs. To end a pair, run `ragon-admin advisor remove` on both computers. It deletes the service, its key, its firewall rule and what the node answered with. Uninstalling the node deletes the same on that computer, but not the pairing on the other one.

An update of the node stops the advisor. Both halves have to run the same engine program, so update both computers and set both up again.

## What a consultation sends

A consultation you ask for sends your question and the folder's uncommitted changes (`git diff HEAD`, cut short when it is very long) to the advisor node.

A consultation the session starts sends more: your messages in the session, its steps with the output of its commands, a summary of the session, and the changes in the folder since the session's first steps, commits included. Long parts are cut short.

The changes are the file contents as they stand in the diff, so anything secret in them is sent too, and so is anything secret in a message or a command's output. Commit, stash or remove what the advisor should not see before you ask, and set the level to `off`, or `RAGON_ADVISOR_LEVEL` to `off` for one session, when nothing should be sent on its own.

The advisor node is one of your own machines. Air gap limits a consultation to the paired node on your network. If the advisor cannot be reached when you ask, you get the reason and no advice.

## Limits

The advisor reads text only; it does not read images. It answers one request at a time, so a request can wait behind another. It does not replace your own review: read the changes and run the tests before you keep them.

The administrator commands are listed in the [administration reference](../reference/admin.md#ragon-admin-advisor).
