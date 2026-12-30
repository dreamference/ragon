# Quick start

Install Ragon, open a project and get an answer from the model on your node. A node is the machine that runs the model; a client is any computer that connects to it.

## Install Ragon

- **Setting up your first node?** [Check your machine](will-it-run.md), then copy the command for your platform from [Install a node](installation.md#install-node). The release installer covers DGX Spark, Linux on AMD Ryzen AI Max, Apple silicon Mac and Windows 11 nodes.
- **Already have a node?** [Install the client](installation.md#install-a-release) on your Linux, macOS or Windows computer. See [Connect from another computer](../nodes/connect.md) for how the client finds the node on your network.

The model weights are tens of gigabytes, so the first start of a node takes a while. On a Linux node, check that the server is answering with `ragon-admin endpoints` (on a Mac or Windows node, `ragon server status`); a client has no `ragon-admin`.

## Get your first answer

Open a terminal in an existing project folder and run:

```bash
cd ~/my-project
ragon
```

Ragon first asks whether you trust the folder. On a Linux node setting up its first account, Ragon opens **Create an account** directly and makes that account the administrator. On a client, you sign in if the node has accounts. If its first account is still needed, Ragon tells you where to create it and starts the session without signing in. A standalone Mac or Windows node has no account sign-in. Later starts use your saved session. [Accounts and signing in](../nodes/accounts.md) has the rest.

Paste this into the session:

> Explain what this project does and show me the files I should read first. Leave the files as they are.

Ragon reads the project and replies in the terminal. Open one of the files it names to check the answer. To continue the same conversation later, run `ragon resume --last`.

Next, follow [Your first coding task](first-task.md) to make a small change and review it.

## Choose where to work

<div class="grid cards" markdown>

-   **[Check your machine](will-it-run.md)**

    ---

    Download and run the offline fit check as that page says (or read [System requirements](system-requirements.md)) to see if your machine is a full node, an entry node or client only.

-   **[Install Ragon on a node](installation.md)**

    ---

    Run the release installer on a DGX Spark, a Linux AMD Ryzen AI Max node, an Apple silicon Mac node or a Windows 11 AMD Ryzen AI Max node.

-   **[Code in a terminal or VS Code](../terminal/overview.md)**

    ---

    `cd` into a repository and run `ragon`, or open the [VS Code extension](../ide.md).

-   **[Use a browser or a window](../apps/overview.md)**

    ---

    Ask, Work and Admin with `ragon web` or the desktop app (`ragon-app` on Linux), or ask from your phone.
    For browser access with a Mac node, open the primary's web UI. A [standalone Mac node](../nodes/mac.md#mac-node-limitations) has no browser sign-in.

-   **[Connect from another computer](../nodes/connect.md)**

    ---

    Install the client on Linux, a Mac or Windows 11 and let it find your node on the network.

</div>
