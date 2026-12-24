# Permissions and sandbox

Ragon runs the shell commands of a task inside a sandbox on your computer: bubblewrap on Linux, Seatbelt on macOS and the Windows sandbox on Windows. The sandbox limits what a command can write. The permission mode decides how wide that limit is.

## The three modes

| Mode | What a command may do | When to use it |
| --- | --- | --- |
| **Read only** | Read files. Changing them needs your approval. | Looking around a project you do not know |
| **Workspace** | Read and write inside the project folder. Writing elsewhere needs your approval. | Everyday work |
| **Full Access** | Run with no sandbox and no approval questions. | Only on a machine or in a container you can afford to lose |

Choose the mode with `/permissions` inside a session, or with the permission picker in the [desktop app](../apps/desktop/use.md) and the [browser page](../apps/web.md). From the shell, set it when you start:

```bash
ragon -s read-only
ragon -s workspace-write -a on-request
```

`-s` sets the sandbox and `-a` sets when Ragon asks you to approve a command. Read each request before you allow it.

## The network

The sandbox has network access in every mode, Read only included, unless you turn on the air gap. Searching the web, fetching pages and installing packages are all shell commands. To keep commands off the network without the air gap, set this in `~/.ragon/config.toml`:

```toml
[sandbox_workspace_write]
network_access = false
```

## Air gap

```bash
ragon
/airgapped on
```

`/airgapped on` gives every command Ragon runs no network at all, enforced by the sandbox. There is then no search, page fetch or package install. Full Access cannot be combined with it.

## What the sandbox does not stop

With the air gap off, a command can talk to services on your machine. If your account can use Docker, so can a command, and Docker access is the same as administrator access to the machine, in every mode. If that matters for a project, use `/airgapped on`, which also hides the Docker socket.

Git settings in a repository can name programs to run. Ragon's own `git` calls refuse such settings, but repository hooks in `.git/hooks` still run. Inspect them before you commit in a repository you do not trust.

The details are in [Privacy](../reference/privacy.md). To run your own checks around tool calls, see [Hooks](hooks.md).
