# Queue tasks

Give Night Shift a list of tasks for a repository, from a `ragon` session or from your shell.

## Queue a task

In the repository, in `ragon`:

```text
/night add Fix the off-by-one in the pager and add a test
/night add --test "pytest tests/test_pager.py -q" Fix the off-by-one in the pager
/night list
/night show <id>
/night retry <id>
/night drop <id>
```

From a shell, write `ragon night add …`, `ragon night list` and so on. Queueing does not use the model.

| Option | What it does |
|---|---|
| `--test "<command>"` | The command that must pass for the task to count |
| `--best-of N` | How many attempts this task gets (3 unless you change it) |
| `--on <primary>` | From a client: send the task to your primary, which works it once. Other [nodes](../nodes/connect.md) only compute the model and refuse it |

Without `--test`, Night Shift uses `[night] test` from `dreamference.toml` or your user configuration, or detects `pytest`, `cargo test` or `npm test`. In best-of-N mode, with no test command, the model judges the attempts that left changes if more than one did.

## Repeat a task

Recurring Night Shift tasks are available on Linux nodes only.

```bash
ragon-admin night every --daily -- Run the slow tests and fix what is flaky
ragon-admin night every --weekly mon --test "pytest -q" -- Update the changelog
ragon-admin night every list
ragon-admin night every drop <id>
```

Choose `--daily`, `--weekly <day>`, `--days mon,thu`, `--every <N>` (nights) or `--monthly <day>`.

## Let it find its own work

Autofill is available on Linux nodes only and is off unless you turn it on. A scheduled night starts
in your home directory, so add this to your user configuration, `~/.config/dreamference/config.toml`,
not to a project's `dreamference.toml`:

```toml
[night]
autofill = true
autofill_max = 5   # 1 to 5 tasks a night
autofill_repo = "~/code/my-project"   # the repository it fills from
```

Each night then starts by queueing small tasks from failing tests in your latest CI run on `main`,
QA findings, and unchecked items or `TODO:` lines in the repository's `specs/` folder. See what it would queue first:

```bash
ragon-admin night autofill --dry-run
```

Autofilled tasks start with `[autofill:...]`. Review them like any other result.

## Next steps

- [The morning report](morning-report.md): read what the night did.
- [Manage Night Shift](manage.md): tidy old runs and fix a night that did nothing.
