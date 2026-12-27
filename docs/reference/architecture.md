# Architecture

See how the Ragon terminal, desktop app and browser connect to the model on your node.

To check the connection from a machine with Ragon installed, run:

```bash
ragon doctor
```

## What runs where

The diagram shows the default ports in a typical local setup.

![Connections from the terminal, browser and desktop to the model server and helpers.](../assets/service-routes.svg)

| Part | Where it runs | What it does |
|---|---|---|
| Model server | Ragon node | Runs the local model and answers requests from Ragon clients. |
| Terminal agent | Your terminal, on the node or another computer | Reads and edits your workspace, runs commands and sends requests to the model. |
| Desktop app | The computer where you open it | Runs Ask and Work and connects to your node. |
| Web app | Served by `ragon web` and opened in a browser | Provides Ask and Work, including access for other devices, signed in with the account it serves. |
| Helper services | The node, where installed and enabled | Search the web, find images, transcribe speech and connect to Google services you authorize. |

Installation and service management vary by node platform. See [Nodes](../nodes/overview.md) and [Sidecars](../nodes/sidecars.md).

## How `ragon` is built

![The source, patches and launcher are combined before building the terminal binary.](../assets/build-route.svg)

The installer supplies a native terminal binary and the helpers for your platform. Building from source uses a pinned copy of the upstream terminal agent plus Ragon's launcher and patches.

## Keeping the host alive

The GPU and operating system on a DGX Spark share memory. Before a model load, Ragon's Linux node checks whether the machine can recover from memory pressure. While the model loads, a watchdog can stop the model container if memory pressure gets too high.
