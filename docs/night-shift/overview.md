# Night Shift

Queue work during the day and read the results in the morning: each task runs on its own git branch,
and **nothing is merged or pushed**.

<!-- video: placeholder for the Night Shift walkthrough (added by the site page) -->

## Start in three steps

1. Turn it on, once, on the machine that runs the model (Linux):

    ```bash
    ragon web start
    ragon-admin night enable
    ```

2. In your repository, queue a task:

    ```bash
    ragon night add --test "pytest -q" "Fix the off-by-one in the pager and add a test"
    ```

3. Next morning, read the report and take the result:

    ```bash
    ragon night report
    ragon night apply <id>
    ```

In a `ragon` session the same commands are `/night add`, `/night report` and `/night apply`.

## When it runs

On a Linux node the default window is 20:00 to 08:00. A Windows primary uses 01:00 to 07:00 for tasks sent to it. On Linux, use these commands to choose a different window:

```bash
ragon-admin night enable --window 23:00-06:00
ragon-admin night status    # the timer, the window and every repository's queue
ragon-admin night disable   # turn it off
```

It gives way to you. A run starts only after the model has been idle for 10 minutes with no `ragon`
session open. On Linux, a scheduled Night Shift start is skipped if a benchmark is running. It never starts or loads the model
server. If the machine is busy for the whole window, the tasks stay queued for the next night.

## Which machines

| Machine | Night Shift |
|---|---|
| Linux node (DGX Spark, AMD Ryzen AI Max) | Runs your queue on a timer |
| Windows primary | Runs tasks sent to it from another computer with `--on` |
| Mac node | Not available yet |

Scheduled automations run on Linux, on a Mac and on Windows. On the last two, [start the web server once](scheduled-tasks.md#on-a-mac) first.

## Next steps

- [Queue tasks](queue-tasks.md): add work, repeat it, or send it to another node.
- [The morning report](morning-report.md): read the results and keep what you want.
- [Scheduled tasks](scheduled-tasks.md): run a prompt on a calendar.
- [Manage Night Shift](manage.md): tidy up and troubleshoot.
