# The morning report

Each night ends with one report that says what happened to every task and which changes are ready
for you.

```bash
ragon night report          # or /night report inside ragon
ragon night apply <id>      # bring a result into your checkout
```

## Read the report

An annotated sample:

```text
# Night Shift — 2026-12-18                            <- one report per run, reports/<date>.md
Run started 01:00, finished 03:12.
## Summary                                            <- counts, then each task with its next command
1 done
- t1 (ready to apply): Fix the off-by-one in the pager — finished, its changes are on a branch; `ragon night apply t1`
## example-repo                                       <- tasks grouped by repository
### t1 — done                                         <- the task's id and its status
- Task: Fix the off-by-one in the pager              <- the task's first line
- Branch: `night/t1`, not merged; `ragon night apply t1` brings it into your checkout
- Changes: 2 files changed, 14 insertions(+), 3 deletions(-)
- Tests: `pytest tests/test_pager.py -q` (--test): passed
- Attempts: 3, nudges: 0, wall time: 14 min 5 s
- Best of 3: 3 of 3 attempts ran; chose attempt 2 by judge; points a2 0.44, a3 0.00   <- how the chooser decided
  - Why: the judge compared the attempts the regression filter kept (2, 3) in pairs and gave attempt 2 the most points (deciding stage: the judge compared the attempts that passed the tests)
  - Judge: 1 call(s); answers in `...`
  - Attempt 1: candidate, 2 files changed, 10 insertions(+), 2 deletions(-), tests failed (exit 1), 12 min 0 s, diff `...`   <- dropped: its tests failed
  - Attempt 2: candidate, 2 files changed, 14 insertions(+), 3 deletions(-), tests passed, 14 min 5 s, chosen: the branch
  - Attempt 3: candidate, 3 files changed, 19 insertions(+), 4 deletions(-), tests passed, 15 min 2 s, diff `...`
## Review                                             <- the git diff command per branch
## Notes                                              <- anything odd about the night
```

Every attempt keeps its diff and logs; the report names where.

## How an attempt is chosen

Each task gets three attempts, one after another. `--best-of N` on a task changes that; so does
`[night] best_of` in the `dreamference.toml` committed in the task's repository, or else in your user
configuration, `~/.config/dreamference/config.toml`. 1 means a single run. Then:

1. Attempts whose tests failed or timed out are dropped (if all failed, all stay).
2. One survivor is chosen outright.
3. Several survivors are compared in pairs by the model, and one wins.

Only the chosen attempt becomes the branch `night/<id>`. Three attempts take about three times as
long as one, so a short window may fit fewer.

## Bring a result back

```bash
git diff --stat main...night/<id>     # look first
ragon night apply <id>                # or /night apply <id>
ragon night apply <id> --attempt 2    # an attempt other than the chosen one
```

`apply` puts the changes into your checkout as **uncommitted changes**, all or nothing: if they
conflict with your own changes it refuses and changes nothing. Review and commit them yourself.
`--attempt N` takes attempt N instead of the chosen one, when you prefer another's approach.
