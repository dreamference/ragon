# Subagents

A subagent is a second agent that a session starts to do one part of a task. It works in its own conversation and returns its result to the session that started it. This keeps long searches and side checks out of the main conversation, so that conversation stays short and focused.

## When to use them

Ask for them when a task has parts that do not depend on each other, for example:

- reading through two areas of a large project at the same time,
- reviewing a change while the main session goes on with the next step,
- looking for the cause of a failing test in several places.

Do not use them for small steps. A subagent starts with less context than your session and has to read what it needs again.

## Ask for them

Ragon does not start subagents on its own: you ask for them, or instructions in your project's `AGENTS.md` or in a skill do. Say what each one should do and what it should bring back:

> Use two subagents. One reads the parser and lists every place it rejects input. The other reads the tests and lists the rejections that have no test. Then combine the two lists.

In a session, type `/subagents` to switch between the session's subagents and read what each is doing.

## They share one model

All agents of a session use the model that your node serves, unless you configure otherwise. A node runs a limited number of conversations at once, so several subagents can take turns, and running more of them does not always finish sooner. See [Model server](../models/overview.md) for how the node serves requests.

## Settings

Set these in `~/.ragon/config.toml`:

```toml
[agents]
enabled = true
max_concurrent_threads_per_session = 3
```

`enabled` switches the multi-agent tools on or off; they are on by default. `max_concurrent_threads_per_session` limits how many subagents can be open at once in one session.

You can also describe your own roles, so that you can ask for one by name:

```toml
[agents.reviewer]
description = "Reads a change and lists problems. Does not edit files."
```

## Permissions and results

A subagent's commands run under the sandbox and permission settings of the session that started it ([Terminal agent](../terminal/overview.md)). Treat its answer as a report to check, not as a fact: read the change and run the tests before you keep it.
