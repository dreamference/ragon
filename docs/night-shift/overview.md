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

Night Shift works between 01:00 and 07:00 unless you choose another window:

```bash
ragon-admin night enable --window 23:00-06:00
ragon-admin night status    # the timer, the window and every repository's queue
ragon-admin night disable   # turn it off
```

It gives way to you. A run starts only after the model has been idle for 10 minutes with no `ragon`
session open. It also waits while a benchmark is using the model. It never starts or loads the model
server. If the machine is busy for the whole window, the tasks stay queued for the next night.

## Which machines

| Machine | Night Shift |
|---|---|
| Linux node (DGX Spark, AMD Ryzen AI Max) | Runs your queue on a timer |
| Windows primary | Runs tasks sent to it from another computer with `--on` |
| Mac node | Not available yet |

Scheduled automations run on Linux and, once you [started the web server](scheduled-tasks.md#on-a-mac), on a Mac. Not on Windows yet: the desktop app does not save a new one there.

## Next steps

- [Queue tasks](queue-tasks.md): add work, repeat it, or send it to another node.
- [The morning report](morning-report.md): read the results and keep what you want.
- [Scheduled tasks](scheduled-tasks.md): run a prompt on a calendar.
- [Manage Night Shift](manage.md): tidy up and troubleshoot.
