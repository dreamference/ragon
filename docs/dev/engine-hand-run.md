# The engine's real-server contracts and their hand run

The engine's `tiny_*` CTests start the real `ragon-serve` on small generated checkpoints; `tiny_app_server` also starts the real `ragon app-server` and has one of its turns answered by that server. They need a GB10, and no runner of this repository has one. The work is therefore split in `.github/workflows/engine-chat.yml`:

| Job | Where | What it proves |
| --- | --- | --- |
| Pinned server build and contract list | GitHub's runner | the pinned engine builds, and its `tiny_*` tests are exactly `REQUIRED` in `scripts/engine_hand_run.py`, each registered once |
| Recorded GB10 run of the pinned server | GitHub's runner | the record of this pin says that a person ran every case of them on a GB10, and all passed but the known failures |

The second job reads `.github/engine-hand-runs/<engine commit>/`:

| File | From | What it holds |
| --- | --- | --- |
| `results.xml` | CTest | one row for each contract, with its output |
| `pytest.json` | pytest itself | for each pytest process its contract, its exit, and every case with its file and the outcome of setup, call and teardown |
| `record.json` | the script | engine commit, test list, CTest's exit, the SHA-256 of the server, the build key and the SHA-256 of the `ragon` program, and `results_sha256`, the SHA-256 of `results.xml`, `pytest.json` and the line `<SHA-256 of the server> <build key> <SHA-256 of the program>` |

`run` loads `scripts/engine_hand_run_plugin/hand_run_cases.py` into every pytest that CTest starts, through `PYTEST_ADDOPTS`. The plugin writes one file per process. CTest tells a test neither its name nor its row, so `run` finds the contract by the command that CTest has registered for it. What a test prints decides nothing.

The check reads the cases from the pinned engine's own `tests/server/tiny_*.py`. Each of them must have passed exactly once, or failed as a [known failure](#known-failures), in the engine's own file, in the one pytest process of its contract. The check is red when:

- the pin has no record, or the record is of another commit or does not match its checksum;
- the record lacks the program's build key or SHA-256;
- the change under check moves the pin or its record, and the record's build key is not that of the commit under check;
- a contract or a case is missing, is there twice, or ran from another file;
- CTest's exit or pytest's exit is not 0, or CTest's totals do not fit the rows;
- a case was skipped, deselected or failed, or CTest cut the output;
- a case marked `xfail` failed or passed and is not a [known failure](#known-failures);
- a contract has no pytest process on record, more than one, or one that did not finish. This also happens when a contract sets `PYTEST_ADDOPTS` itself, switches the plugin off, starts a second pytest, runs its cases in `pytest-xdist` workers, or has the same command as another contract.

It is never skipped, because GitHub shows a skipped job as passed. Subtests that pass are no fault.

The record does not show a second pytest that a case starts with an emptied environment, because the plugin does not reach it.

Nor does it show a case that pytest never collected, for example because a `conftest.py` stops the collection of its file or of one of its parameters.

A record is one person's statement. The check finds a record that is incomplete, stale or damaged. It cannot tell who ran the tests, on which machine or with which server; the reviewer of the pin vouches for that.

### Known failures

`KNOWN_FAILURES` in `scripts/engine_hand_run.py` lists the only cases that may fail, each with its exact name and the number of its bug. The engine has to mark such a case `@pytest.mark.xfail(strict=True, reason="bug #N: ...")` with the same number, without a condition, and the run has to report that reason as an expected failure of the call. The run (before it uses the GPU) and the check both refuse:

- a listed case that the pinned engine does not have, or does not mark so;
- a listed case that passed, was skipped, or failed in its setup or teardown or for another reason;
- the same outcome of any other case.

When the engine repairs the bug and drops the mark, remove the entry in the commit that moves the pin. To accept a new one, add it together with the pin that brings the mark.

### Which program ran

`ragon-admin codex build` writes `build-key` beside the program's `bin/`: a digest of all it is built from (the Codex pin, `codex-patches/`, `ragon-rs/`, the automations contract, the web UI, the version and the build profile). `run` reads it there and refuses, before it uses the GPU, a program without one or with another key than its own checkout's. The check computes the key again from the commit under check, by the same rule. The key names files, not a commit, so it stays right when a landing gives the commit another id.

- The key has to fit when the pin lands: the check compares it in a push or pull request that moves `ragon-engine` or changes the record of the pinned commit. A push is compared with the branch as it was before, a pull request with the line it goes to.
- An area line (`next/<version>-<area>`) or `main` that takes a pin over by a merge does not need the key again: an area line is also compared with its merge base with its release line, `main` with its merge base with each release line (`next/<version>`). A release line is compared only with its own past, whatever another branch has.
- Once the pin has landed, the program may change. Any other push, and a start by hand, checks the record without the key; another key is then one line in the log ("No fault, ...").
- The push that creates a branch has nothing before it, so all it adds to `main` counts as the change: it is compared with the merge base of the two. If that cannot be found, the key has to fit. A new `next/` branch that takes a pin `main` does not have yet therefore needs the key once, also when the pin has landed on another `next/` branch; if the program has changed since, that first run is red and the later ones are not.

### The line moved between the run and the landing

Only the files above matter: `codex`, `codex-patches/`, `ragon-rs/`, the automations contract in `contracts/`, `desktop/ui/`, the version in `dreamference/` and `dreamference/runner/codex_branded_builder.py`. If none of them changed on the line since the run, the record still fits. This prints the key of a checkout; compare it with `ragon_build_key` in `record.json`:

```bash
python3 -c 'from scripts.engine_hand_run import checkout_key; print(checkout_key())'
```

If it differs, put the pin on the new line, build the program again there, remove the record's folder and make a new run, about 3 minutes on the GB10. The server need not be built again. Make the run last and land the pin directly after it.

### What the key does not show

- The key does not cover the compiler or the build machine, and nothing ties it to the bytes of the program: a program copied by hand over the built one, beside the old `build-key`, is not noticed. The recorded SHA-256 lets a reviewer compare the two.
- A changed digest of the server or the program is noticed because `results_sha256` covers both. `run` also compares the recorded server with the file it ran; where that build still exists, `check --build <build directory>` does so again. GitHub's runner builds its own server, whose bytes may differ, so it compares only the record. Someone who writes a whole false record, with a new `results_sha256`, is not found by this check.

## Make the run

On a GB10, in a checkout of this repository whose `ragon-engine/` is at the commit to prove, with Python's `pytest` installed and the `ragon` program of the same checkout built (`ragon-admin codex build`; [codex-build.md](codex-build.md)).

The tests load small checkpoints. A model server may stay up if there is at least 23 GiB of available host memory (`MemAvailable` in `/proc/meminfo`).
The tiny chat servers need about 6 GiB for scratch space and leave a 16 GiB host reserve.
If another user owns the shared pytest temporary directory, set `TMPDIR` and `PYTEST_DEBUG_TEMPROOT` to a private directory you own with mode `0700` before running the tests.

```bash
bash scripts/engine_server_build.sh ragon-engine ~/engine-hand-run      # no GPU; JOBS=8 for more compilers
flock ~/.ling-gpu.lock python3 scripts/engine_hand_run.py run ragon-engine ~/engine-hand-run .github/engine-hand-runs ~/.local/share/dreamference/ragon/bin/ragon
```

The last argument is the program. It must stand where the build put it, with its `build-key`. The script hands it to `tiny_app_server` as `RAGON_BIN` and does not start without it. Started without `RAGON_BIN`, for example by a plain `ctest`, that contract is reported as skipped, and a record refuses a skipped contract.

The run stops itself after 570 seconds, and what did not run is then missing from the record. Commit the new folder together with the pin. A run that does not prove every contract writes no record: it leaves what ran in `~/engine-hand-run/attempt/`, and the same command starts again. An existing record is never overwritten; remove its folder first to record that commit again.

## Start the check by hand

Actions, *Pinned server chat*, *Run workflow*: choose the branch, give the engine commit and `results_sha256` from its `record.json`. The check refuses a commit the branch does not pin. GitHub offers the button once the workflow file is on `main`; pushes to a release line and pull requests that move the pin run the same check without it.

## A new contract

Add its name to `REQUIRED` in the change that moves the pin. Until then the first job is red and names it.
