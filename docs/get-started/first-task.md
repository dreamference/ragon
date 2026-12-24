# Your first coding task

Ask Ragon to make one small change in a Git repository, then check the change yourself. You need a [node or a client with a node](quickstart.md) and a project that has a README.

## Start from a clean project

Pick a Git project with no uncommitted changes, so that the difference at the end shows only this task. In its folder, check the state and start a session:

```bash
git status --short
ragon
```

An empty `git status` output means the working tree is clean.

## Send the task

Type or paste this request:

> Read the README and the project files. If the README is missing a verified command for running the tests, add a short section with that command. If the command is already there or you cannot verify it, leave the files as they are and tell me why. Leave any edit unstaged.

A good first request says what to look at, what to change, when to change nothing and what to leave for you. Ragon reads the files, may run commands, and writes a summary of what it did.

When Ragon asks to approve a command, read the command before you allow it. The sandbox and approval settings decide what it may do without asking; see [Commands and flags](../terminal/commands.md).

## Check the result

When Ragon finishes, read its summary and close the session. In the same folder, run:

```bash
git status --short
git diff
```

If Ragon made an edit, the README should be the only file listed, and the diff should contain the instructions it described. Run the test command it wrote down to confirm that it works. If the README already had the instructions, or Ragon could not verify a command, a clean working tree is the expected result.

To undo the edit, restore the file with `git restore README.md`.

## Do the same task in a window

In the [desktop app](../apps/desktop/use.md) or in the [web interface](../apps/web.md), choose **Work**, open the project folder and send the same request. **Ask** is for questions that belong to no project.

![The message box in Work: the project notes-app is chosen above it, and the request from this page is typed in](../assets/first-task-request.png)

When Ragon has finished, choose **Review** at the top right. It shows what the last turn changed, line by line, beside Ragon's summary. In this example, Ragon ran the tests of a small project first and then added the command to its README.

![Work after the task: Ragon's summary in the middle, and the Review panel on the right with the six lines added to README.md](../assets/first-task-review.png)

![The desktop app after the task: the request and the answer in a Work chat, and beside them the Review pane with the lines added to the README.](../assets/desktop/first-task.png){ width="1280" height="800" loading="lazy" }

In the desktop app, open **Review** in the chat toolbar to read the difference without leaving the window. See [Review code changes](../apps/desktop/review.md).

## Next steps

- [Terminal agent](../terminal/overview.md): what else the agent can do, such as running a task once with `ragon exec`.
- [Night Shift](../night-shift/overview.md): queue a task to run overnight and read the report in the morning.
- [VS Code](../ide.md): use Ragon inside your editor.
