# Air gap

Keep the agent off the internet with one command, and check for yourself what reaches the network.

```bash
ragon airgapped default on      # every new session starts without network
```

Inside a running session on Linux or Windows, type `/airgapped on`. On Windows, air gap requires a working elevated sandbox. See [Installation](../get-started/installation.md) for Windows setup. To lift the air gap for the session, enter `/airgapped off` yourself.

## What "on" does

The command sandbox gives everything the agent runs no network: web search, `curl`, `git fetch` and `push`, and package installs fail on purpose, and the agent is told so. The model still works, because it runs on your node, not on the internet.

On a Mac the level is set when `ragon` starts: run `ragon airgapped default on` and start `ragon` again.

A configuration file in a repository can only tighten your setting, never loosen it.

`/airgapped on` covers what the agent runs. It does not unplug the node: downloads you start yourself, updates and [remote access](remote.md) still use the network. Image search is the exception: with the level at `on`, `ragon-admin images start` and the Admin app refuse to start it, and `ragon-admin server start` sets up no Google, image search, speech-to-text or text-to-speech service that the node does not have yet. The embedding service needs no download once its image and model are on the node, so it still starts.

At `on`, `ragon exec-server --remote URL` registers this machine only with a registry on your own network. Any other registry is refused before a request leaves.

## Check what reaches the network

```bash
ragon-admin audit egress        # DGX Spark and Linux: traces one real session
ragon audit egress              # Windows
```

The audit lists every network destination and process, with a verdict. A Mac node has no audit yet.

On a primary with paired nodes, model requests still go to those nodes at `on`; they stay inside your cluster. The audit names each node and fails when the primary's gate connects to any other machine. Run it on the primary; the nodes have no audit of their own.

See also [Privacy & security](../reference/privacy.md).
