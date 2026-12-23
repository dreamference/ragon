# The engine's real-server contracts and their hand run

The engine's `tiny_*` CTests start the real `ragon-serve` on small generated checkpoints. They need a GB10, and no runner of this repository has one. The work is therefore split in `.github/workflows/engine-chat.yml`:

| Job | Where | What it proves |
| --- | --- | --- |
| Pinned server build and contract list | GitHub's runner | the pinned engine builds, and its `tiny_*` tests are exactly `REQUIRED` in `scripts/engine_hand_run.py`, each registered once |
| Recorded GB10 run of the pinned server | GitHub's runner | the record of this pin says that a person ran every case of them on a GB10, and all passed |

The second job reads `.github/engine-hand-runs/<engine commit>/`: `record.json` (engine commit, test list, SHA-256 of the results, CTest's exit) and `results.xml` (CTest's report). In `results.xml` pytest itself names every case that passed, with its file (`PASSED tests/server/tiny_chat.py::test_greedy_chat`). The check reads the cases from the pinned engine's own `tests/server/tiny_*.py` and compares the two lists one for one, so a contract that ran another file is refused even when the number of cases is right. The report must hold one row for each contract and nothing that CTest does not write. It is red when the pin has no record, and when the record is of another commit, does not match its checksum, lacks a contract or a case, has a contract twice, has a CTest exit other than 0, or holds a failed, skipped or cut-off test. It is never skipped, because GitHub shows a skipped job as passed.

A record is one person's statement. The check finds a record that is incomplete, stale or damaged. It cannot tell who ran the tests, on which machine or with which server; the reviewer of the pin vouches for that.

## Make the run

On a GB10, in a checkout of this repository whose `ragon-engine/` is at the commit to prove, with Python's `pytest` installed. The tests load only the small checkpoints; a model server may stay up if 17 GB of memory is free (`tiny_memory_gate` holds 6 GB for a moment and keeps 10 GB free).

```bash
bash scripts/engine_server_build.sh ragon-engine ~/engine-hand-run      # no GPU; JOBS=8 for more compilers
flock ~/.ling-gpu.lock python3 scripts/engine_hand_run.py run ragon-engine ~/engine-hand-run .github/engine-hand-runs
```

The run stops itself after 570 seconds, and what did not run is then missing from the record. Commit the new folder together with the pin. A run that does not prove every contract writes no record: it leaves what ran in `~/engine-hand-run/attempt/`, and the same command starts again. An existing record is never overwritten; remove its folder first to record that commit again.

No record is committed today. The first run, of engine `c5c9d17a` on 2026-12-23, passed, but its report holds only the number of cases of each contract, not their names. The commit that ragon pins next needs a new run.

## Start the check by hand

Actions, *Pinned server chat*, *Run workflow*: choose the branch, give the engine commit and the SHA-256 of `results.xml`. The check refuses a commit the branch does not pin. GitHub offers the button once the workflow file is on `main`; pushes to a release line and pull requests that move the pin run the same check without it.

## A new contract

Add its name to `REQUIRED` in the change that moves the pin. Until then the first job is red and names it.
