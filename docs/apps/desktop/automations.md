# Automations in the desktop app

Give Ragon a task that repeats, such as a dependency check every weekday morning, and read the results in **Scheduled**.

Automations in the app are switched off by default. Without the switch, **Scheduled** shows [Night Shift](../../night-shift/overview.md) only. On Linux, you can also create and manage the same tasks [from the terminal](../../night-shift/scheduled-tasks.md), with no switch. On a Mac, [start the web scheduler](../../night-shift/scheduled-tasks.md#on-a-mac) and manage tasks in **Scheduled**.

## Turn it on

The Mac web scheduler setup below requires signing in to the desktop app with an account that
this machine's Ragon web server serves.
A [standalone Mac node](../../nodes/mac.md#mac-node-limitations) keeps no accounts, so you
cannot save an automation from the desktop app through this setup on that node.
A Mac node in a cluster also refuses the desktop app's sign-in. In that case,
use the primary's web UI.

On Windows, automations require the elevated Windows sandbox. The installer sets it up when you accept its Administrator prompt. See [On Windows](../../night-shift/scheduled-tasks.md#on-windows) for scheduler setup.

1. Add this to `~/.ragon/config.toml`. If the file already has a `[features]` section, add only the second line to it.

    ```toml
    [features]
    scheduled_view = true
    ```

2. Start the scheduler on the same computer and keep it running. Tasks start, and their results appear, only while it runs:

    ```bash
    ragon web start
    ```

3. Close the desktop app and open it again.

## Create an automation

1. Open **Scheduled** and select **New automation**.
2. Enter a name and the instructions. Nobody is there to answer questions during a run, so say what to check and what to report. Ask Ragon to end with `NO_FINDINGS` when there is nothing to report.
3. Choose the schedule. The form shows the next five runs, in UTC.
4. Choose up to ten projects. With **Dedicated background worktree**, a run works in its own copy and leaves your checkout alone. **Local project directory** works in the folder itself.
5. Read **Unattended permissions**: it shows what a run may do without asking. Then select **Create automation**.

![The New automation form: name, instructions, a weekday schedule with its next five runs, the project and where it runs.](../../assets/desktop/automations.png){ width="1280" height="800" loading="lazy" }

**Model, limits and notifications** holds the time limit (30 minutes unless you change it, 90 at most; waiting for a free seat on the model does not count, up to 30 minutes), what happens to a missed run, and when you are notified.

## Read the results

**Runs to look at** lists the runs that found something or wait for your approval. **All runs** has the rest. Select a run to open its chat in Work, with its last message and its changes.

- **Apply** writes the changes into your checkout, uncommitted. [Review them](review.md) before you commit.
- **Discard** saves a snapshot and removes the run's worktree and branch.
- **Pin** keeps the worktree. **Archive** takes the run off the list.

## Pause or delete one

Use **Run now**, **Pause**, **Edit** or **Delete** beside the automation. On Linux, `ragon automations doctor` diagnoses missing runs. On a Mac, use `ragon web status` to check that the scheduler is running and confirm you are still signed in to macOS.
