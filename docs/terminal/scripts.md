# Run from a script or CI

Use `ragon exec` to run a task from a script or CI job without opening the interactive terminal interface.

On a runner with Ragon installed and access to your node, open the repository and run this read-only task in a POSIX shell:

```bash
ragon exec -s read-only "Summarize this repository and tell me how to run its tests." < /dev/null
```

The same command works from Bash on Linux or macOS. The input redirection tells Ragon that there is no more input. If you have a prompt file instead, pass it on standard input:

```bash
ragon exec -s read-only - < task.txt
```

## Set up the runner

Use [Installation](../get-started/installation.md) to install a client on the runner. Before adding the command to CI, run it once under the same account to check that it can reach the intended node and that any required access has been set up. Store credentials in the runner's secret store.

Start with `-s read-only` for questions and reviews. For a task that needs to make changes, use `-s workspace-write` and give the runner its own checkout. Review the diff afterward. Keep required build and test commands as separate CI steps so their exit codes decide whether the job passes.

## Use the output

By default, the final answer goes to standard output. Use `--json` for a stream of JSON events or `--output-last-message <file>` to save the final message. Treat the answer as task output. A successful process exit does not certify the correctness of a suggested change.

Run `ragon exec --help` for the options your installation supports.
