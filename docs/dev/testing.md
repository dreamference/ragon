# Tests never touch the real machine

Developer notes behind the first hard rule in `AGENTS.md`.

## The user's files

`tests/conftest.py` gives every test its own `HOME`. Before it existed, the suite rewrote the real `~/.continue/config.json` on every run.

HOME alone does not reach paths a module computed at import (`VLLM_CACHE_HOME`, the ragon install paths), so the same fixture re-points every string/`Path` attribute of every `dreamference` module that lies under the real home (outside the checkout) into the test's home. Before that, a test stamped the real compile-signature file and the next real `server start` discarded the torch.compile cache.

## Running containers

Without a guard, an offline test run would recreate the live Gmail sidecar with a temp folder and a test secret, and Gmail search would answer "unauthorised".

conftest now fails any real `docker` command that changes something and never runs one that reads (`info`, `version`, `ps`, `images` and `ls` answer empty, every other read "No such object"; a stand-in `docker` in the run's own temporary folder, and the tests with a container mark whose opt-in variable is set, run as written. Overlay tests also require exactly `RAGON_OVERLAY_LIVE=1` and an active fixture lease), stubs `GoogleService.start`; a test of it restores it from the `REAL_*` names in conftest. The sidecar tests (`test_image_search_sidecar.py`) put a recorder in place of `subprocess.run`. A test needing a real path must opt in explicitly.

## The same rule elsewhere

- Tests never write `/etc/avahi` or run sudo (conftest points `NodeServiceFile.service_path` at scratch; [node.md](node.md)).
- Tests never make or lock the Advisor's folder in the Windows folder: conftest puts `WindowsServiceManager.machine_folder` in a temporary one.
- Tests never read or change this machine's Wi-Fi: conftest stubs `WifiPowerSave._read`, so whether this machine is on Wi-Fi with power saving on decides no test of `host check`, `host setup`, `node enable` or `node prepare`, and fails any `nmcli` or `iw` command carrying a word that changes something (`modify`, `set`, `up`, `down`, `connect`, …; `_changes_network`). A test of the Wi-Fi check sets its own `_read` (`tests/test_wifi_power_save.py`); the launcher's Rust tests of the same reading take the commands' output as strings and run nothing ([node.md](node.md#advertising-a-node)).
- Night Shift's tests use a scripted stand-in for `ragon` and never create a real scope or unit ([night-shift.md](night-shift.md)).
- SWE-bench's tests never start a container or touch the real cache ([swe-bench.md](swe-bench.md)).
- `ragon-docs` tests never run with the real `HOME` ([local-file-index.md](local-file-index.md)).
- **A harness that runs the real `ragon` with a scratch `CODEX_HOME` sets `DREAMFERENCE_RAGON_DOCS=0`** (the egress audit, a Night Shift task, `ragon-admin codex test`; do the same in any ad-hoc check). Once two checks run right after `codex build`, each with a fresh `CODEX_HOME` beside the real `HOME`, had the launcher's `ragon-docs session` add `~/Documents` and `~/Downloads` to the empty home and embed all of `~/Downloads` from nothing (2 h 10 min of CPU in 32 minutes), which held up that night's SWE-bench run. `ragon-docs` now indexes on its own only in `~/.ragon` (LOCAL_INDEX §9), but the variable keeps the session from starting at all. A harness that gives the session its own `HOME` as well (`audit egress --docs`, `--sync`, the desktop e2e) is safe as it is.
- The vLLM launcher is tested against test-only recipes (`vllm_recipes` in `tests/conftest.py`; [models-and-engines.md](models-and-engines.md)).

## The built binary and the model server

The suite is offline by construction, not by habit. Now `tests/conftest.py` fails any
test that spawns a binary of the install (the links in `~/.local/bin`, the install directory
`~/.local/share/dreamference`, the build cache) or connects to the model server's ports (8000, and
18000, the engine behind the gate): the message names the path or the address. Before that, a
suite run during a benchmark started the installed `ragon`, which waited behind the model gate, and
the only way to know was to watch the process list. A test that needs an agent writes a scripted
stand-in under its own `tmp_path` and passes its path (`FAKE_RAGON` in `test_night_shift.py`,
the `strace` stand-ins in `test_egress_audit.py`); a test that needs a server starts one on a free
port. The one opt-out is the marker `installed_binary` (registered in `pyproject.toml`): it is set
on the whole of `test_ragon_slash_commands.py`, whose point is the built `ragon`, and whose live
tests skip on their own while no server answers or the gate is closed. Mark nothing else with it
without a reason of the same kind.

A test of the built program takes the one named in `RAGON_BIN`, else the installed one, and the
installed one only when it was built from this checkout: `tests/built_ragon.py` compares the
`build-key` beside it with the checkout's, and another build is skipped by name.

Now no test reaches the network: conftest stubs `ReleaseAssetDownloader.ensure` (answers "complete", so `server start` proceeds) and makes `download` and `_fetch` fail the test, and the socket guard above refuses any connection to an address that is not loopback. Before that, `server start` tests downloaded the ScaleSearch drafter's release assets from GitHub for real and the suite hung. A test of the downloader restores the three from the `REAL_RELEASE_*` names (`_release_server` in `test_hardware.py`).

The suite's time is process start-up and the sleeps the stand-ins play out, not the machine: the
Night Shift and egress-audit tests run several stand-in processes each and take 1 to 4 s; the rest
is about 0.1 s a test. The suite now holds about 6,700 tests - run
`.venv/bin/python -m pytest tests --collect-only -q` and read the trailing
"N tests collected" line to count them - and a full run takes tens of minutes.

For a native macOS Python run, put Node.js 22 on the job's `PATH` before pytest.
The IDE packaging, phone and Ask browser-driver tests invoke Node directly.

The suite runs in parallel with pytest-xdist (pinned in the `dev` extra):
`-n auto --dist worksteal` starts one worker per core, and an idle worker takes queued tests from a
busy one, so the few long Night Shift tests do not leave a tail. On a 20-core box the run drops
from about nine minutes to about one and a half. Every test is
safe in parallel because each one has its own `HOME` and `tmp_path` (session fixtures are per
worker), takes a free port when it needs a server, and shares no module global with another
test. Keep it so: a new test never writes a fixed path, binds a fixed port or relies on another
test having run first.

## The code-standard ratchet

The Python standard (`specs/DREAMFERENCE_PYTHON_QUALITY.md`) is checked inside the suite, not in
a CI job, by two tests built (spec §11):

- `tests/test_code_quality.py` runs `ruff check` and `ruff format --check` over `dreamference/`
  and `tests/`, plus the project checks no linter knows (`PQ001` a second class in a file, `PQ002`
  an `__init__.py` without `__all__`, `PQ003` work at import time), and compares the counts per
  file and per rule with `tests/quality_baseline.json`. A file the formatter would change counts
  as one `ruff-format` finding: the files unformatted are in the baseline, every
  other file must stay formatted.
- `tests/test_typing.py` runs mypy (`[tool.mypy]` in `pyproject.toml`) over `dreamference/` and
  compares its errors per file and error code with `tests/typing_baseline.json`.

A count above its baseline fails and names the file and the rule; **a file missing from the
baseline, a new one, counts from zero**, so it is formatted and clean from its first commit.
In code written in today's house style the findings are mostly ones the tools fix themselves:

```bash
.venv/bin/ruff format <file> && .venv/bin/ruff check --fix <file>   # then: ruff check <file>
.venv/bin/mypy                                                       # from the checkout's root
```

A count below its baseline passes with a warning in the summary; lock the cleanup in with the
same commit:

```bash
.venv/bin/python tests/test_code_quality.py --update-baseline
.venv/bin/python tests/test_typing.py --update-baseline
```

What the tools do not fix, and how the held branches cleared it without changing behaviour:

- `PQ001` (a second class in a file): each extra class moves to its own module and the original
  module imports it and lists it in `__all__`, so every existing import path keeps working. Shared
  constants move with the class that needs them, never the other way round (no import cycle).
- `PLR2004` (a magic value in a comparison): a named `Final` constant at module level.
- `PLR0911`, `C901`: pull a block into a small helper that returns the same values in the same order.
- `ANN401` (`Any` in a signature): `object`, or a small `Protocol` of the methods the code calls.
- `T201` (`print`): `sys.stdout.write(text + "\n")` or `sys.stderr.write(...)`, byte for byte the same output.
- mypy `Any | None` indexing after a validity check: a `cast` at the point the check has passed.

Run the focused tests of every file you touched after such a change, not only the two ratchet tests.

`--update-baseline` refuses to raise a count. `--allow-raise` writes anyway, for a reviewed
exception or a re-recording over others' merges, and the commit says why. Both tests fail (they
never skip) when ruff 0.16.10 or mypy 2.4.0 is missing or another version: the message gives
`.venv/bin/pip install -e .[dev]`. They add about 1.2 s to the suite; mypy's first run in a fresh
checkout or worktree fills `.mypy_cache/` and takes about 14 s more.

A branch opened earlier that adds Python files fails here after its rebase until those
files are formatted and fixed as above.

## Coverage per component

Every component of `tests/coverage/components.toml` has two numbers, lines and branches covered
(regions for Rust) and killed mutants, printed by `scripts/coverage.py table`. Two checks use them:

- **A change**: `.github/workflows/coverage-change.yml` runs `scripts/coverage_change.py --gate` on
  the Python code a pull request touches, base against head, inside five minutes. A lowered number
  is a warning until the day `blocks_from` in `tests/coverage/floors.toml`, and stays one until
  `approved` there is true. After that it is a red check: lowered coverage in any component, a
  lowered mutation score in a safety component (class S), added code below the floor for new code,
  and changed code of class S or P that no test names. Rust and TypeScript changes are only named.
- **Everything**: `.venv/bin/python scripts/coverage_full.py --out DIR` on a build host, after
  `ragon-admin codex build` and with `cargo-llvm-cov` on PATH. It prints the table and every
  component below its floor; each of those is one tracker issue.

The floors come from a measurement, not from a wish: `scripts/coverage_gate.py floors TABLE.json`
takes the 25th percentile of a class for its components and the median for new code, both rounded
down to a multiple of 5. Only the owner approves or lowers them; raise them with each release.
A change that must lower a number needs an entry in `tests/coverage/exceptions.toml` with a reason,
a tracker issue, the release lead's approval and its last day.

## Daily QA on the idle machines

Three machines run a QA pass every morning (owner's decision): the two idle ones and, lightly, the old Mac. None is part of the unit suite: they install real releases, talk to the real node and run on real hardware, which the rules above keep the suite from ever doing. All are started by user timers on the node, never by GitHub's `schedule` trigger, which does not fire in this repository; the timers' commands run in `ragon-batch.slice` at nice 10. The units, the machine names and any address stay on the node, outside the repository.

- **Windows (06:30 UTC)**: `.github/workflows/windows-qa.yml` on the self-hosted x86-64 Windows runner, dispatched by `scripts/qa/dispatch_windows_qa.sh` (`gh workflow run windows-qa.yml --ref main`, then a wait for the result). Jobs, one after another on the box: the Python suite on Windows; the desktop app's unit tests and typecheck (`desktop/ui`, `desktop/electron`; the e2e suite is skipped with a note, since the runner is a service in session 0 with no display and the e2e stand-in for `ragon` is a POSIX script); the release before the latest installed with `install.ps1`, `ragon update` to the latest (binaries and app), `ragon uninstall` and the app's uninstaller, as the runner's standard user; and last, a build of ragon with the public web service's install and tunnel checks, and the launcher's cargo tests with the public page tests in three parts of their own (`scripts/qa/windows_qa_launcher.py`): a build and every test program do not fit one job on a hosted machine. It yields to release work: its first job, on GitHub's runner, waits while a `release.yml`, `release-dry-run.yml` or `windows.yml` run is queued or running (three hours, then the day is skipped), and between its box jobs a queued release job takes the runner first. The runner's job-started hook lists `windows-qa.yml` among the workflows it accepts. A failure keeps one issue, "Windows QA failing" (closed by the next green run on main), and the dispatcher alerts the owner.
- **x86-64 Linux desktop (07:00 UTC)**: `scripts/qa/run_desktop_qa.py --host <ssh alias>` runs `scripts/qa/desktop_linux_qa.sh` over SSH inside a transient user scope on the desktop (6 GB, four CPUs' worth, nice 19, idle disk class). It runs `ragon update` on the desktop's own release install, `install.sh --role client` from the latest release into a throwaway `HOME`, `ragon --version`, one `ragon exec "Reply with exactly one word: pong"` against the node over the LAN (the node's mDNS name) and over the remote-access overlay (its overlay name, while the desktop's overlay client is connected), `ragon web` answering on both, and, from a fresh clone of main in a virtualenv (PyTorch from its CPU index), the wheel and the full test suite. A model gate answering HTTP status 403 (a benchmark run) skips the `exec` legs. Where the desktop's `soffice --version` fails, the suite there leaves out `ragon desk check`'s DOCX, XLSX and PPTX cases and reports them as skipped with the reason, and `--office-guest <ssh alias>` names a Linux guest where `scripts/qa/desk_office_guest.sh` runs those three against main (it needs git, python3 with venv, LibreOffice and an installed `ragon-docs`); a guest that fails them, cannot be reached, is not reported free by the booking check (a counted run holds it, or the check cannot answer) or was not named fails the run. The node computes both of its names at run time and passes them in. The report is `~/.local/state/dreamference/qa/desktop/<time>.{json,md,log}` (`latest.*` the newest); the owner is alerted only when a check fails or the desktop cannot be reached.
- **Old Mac mini (07:30 UTC)**: `scripts/qa/run_desktop_qa.py --host <ssh alias> --platform macos` runs `scripts/qa/macos_qa.sh` over SSH at `nice` 19 and `taskpolicy -b` (macOS has no scope to cap it with). The Mac is a person's 8 GB machine on macOS 12 with a browser open, and it stands for the low end of users, so the run is light: nothing is built or compiled, everything happens in throwaway `HOME`s under `~/.cache/ragon-qa/run` (deleted at the end), and the Mac's own `ragon` and `Ragon.app` are compared before and after to prove nothing leaked. Checks: `install.sh --version <previous release> --no-app` and `ragon --version`; `ragon update` from it to the latest; `install.sh` of the latest with the app's dmg installed into a throwaway folder (`RAGON_APP_DIR`; without it the script would install into `/Applications`); one `ragon exec` ("pong") against the node by its mDNS name over the LAN; the installed app's first window, as the audit's session (`RAGON_APP_AUDIT=8`: window hidden, bundled `ragon` started, quit) with a scratch `--user-data-dir`, skipped while under 15% of the Mac's memory is free or while this user is not logged in at the console (Electron never reaches `ready` without that session, so a Mac rebooted to its login window says nothing about the app); `ragon uninstall --purge --yes`. The release's own `install.sh` is run first without `--version`, as a user would; if it finds no tag in GitHub's compact answer that is recorded as a failure and the legs go on with `--version`. macOS has no `timeout(1)`: the script's `tmo` uses perl's alarm. Same report format as the desktop run, in `~/.local/state/dreamference/qa/macos/`; a failure or an unreachable Mac goes to the coordinator's inbox (`coord-inbox add --action`), not the owner. A GitHub API rate limit (60 an hour for the whole public address) skips the checks that need it, as on the desktop.
- **Browser smoke (timer not installed yet; proposed 08:15 UTC, after the benchmark nights)**: `scripts/qa/browser_smoke_nightly.sh --notify --ragon <launcher> --chromium <browser>`, for a user timer on a node with a deployed model named in `DREAMFERENCE_VLLM_HOST`; the script's header has the timer's command. The model reads three loopback pages with the browser tools in a throwaway profile (`scripts/browser_eval.py --nightly-smoke`), and every page must be read by the browser itself. A failure alerts the owner; a model server held by a benchmark (HTTP 403) ends the run with exit 75 and no alert. `runs/7156.sh` runs the same script against a release kit.
- **Fresh-machine check (planned; not a release gate yet)**: `scripts/fresh_machine_check.py --host <worker ssh alias> --candidate X --previous Y [--evidence DIR]` is a plan whose step commands F2-F8 are not verified against the CLI (`--password-env`, `server start --stand-in` and `exec --address` do not exist yet), so no release may cite it until each step has passed once on a worker box. Its intent: one command in a throwaway container, never on the primary: install the candidate as a node, start it with a stand-in model, make the first account through the first-run form path, start the agent by the local address and by the node's secure name, one-shot question, sign out and in, then install the previous release, break it as 0.9.9 was broken and upgrade. Exit 0 only when every step passes; `--dry-run` lists the steps and is never a pass. `tests/test_fresh_machine_check.py` covers its plan and exit codes; `tests/test_signin_area_addresses.py` and `ragon-rs/src/signin_area_tests.rs` cover the address and trust rows below it.
- **Release dry run (02:07 UTC)**: `.github/workflows/release-dry-run.yml`, dispatched by a node's `ragon-release-dry-run.timer` (`workflow_dispatch`). The workflow has no `schedule:` trigger of its own (removed: with both it ran twice a day); the timer is the only scheduler. Pushes to `release-dry-run/**` and hand dispatches still run it.
- **Unrun tests (by hand)**: `.github/workflows/unrun-tests.yml` runs real tests no release workflow ran (tracker issue 90) as non-blocking checks: every job and step has `continue-on-error`, nothing is required. A red step is a finding for the tracker issue named in the step; move a test into `release-build.yml` once it has been green for a while. The two Windows rows are the `sidecars-unrun` job of `rel11-windows-sidecars.yml`.
- **Client update tests (on a push that touches the updater, or by hand)**: `.github/workflows/client-update-tests.yml` runs `runs/7227.sh`, the two-version client update against a signed stand-in release. It is the only workflow that builds with the launcher's `standin-release` test feature; it ships nothing, and `tests/test_standin_release.py` keeps the feature out of every other workflow.
- **Engine contracts (by hand, once per engine pin)**: the pinned engine's `tiny_*` server tests run on a GB10, and `.github/workflows/engine-chat.yml` checks the committed record on GitHub's runners: [engine-hand-run.md](engine-hand-run.md).

## Tests that need a real machine

Some of the launcher's tests are `#[ignore]` because they need a real machine: the remote join's eight service proofs (Windows, an administrator, no NetBird installed), LAN discovery (a node's advert and multicast) and the memory guard's host readings (macOS with Metal). `scripts/qa/box_proofs.py` holds their names and runs them one at a time in the Codex export with `cargo test --release -p ragon-launcher --lib -- --ignored --exact <name>`. A name counts only when its own line says `ok` and one test passed: cargo exits 0 for a name that is gone, compiled out or no longer ignored, so the exit code alone proves nothing. A skipped, missing or red name fails the run.

- `box_proofs.py windows`: the `box-proofs` job of `windows-qa.yml`, always on GitHub's runner. It installs, breaks and removes a real NetBird service, so it stops before touching anything on a machine that already has one; then it advertises a node itself and runs LAN discovery against it.
- `box_proofs.py lan`: LAN discovery alone, on any system (needs the `zeroconf` package).
- `macos_qa.sh --box-proofs <codex-rs folder>`: the host readings, run by `mac_nightly_launcher.sh` on the project Mac after the launcher's tests. The daily run on the old Mac still compiles nothing.

A new ignored test of the join's proofs is added to the list there; `tests/test_box_proofs.py` fails until it is.

## A failing test for an open bug

A failing test for a bug is written first, by a different job than the fix, and lands on the release line at once, marked expected-to-fail with the bug number. It fails for the reported reason, not any error. Add one line `<issue number> <repo path>::<test name>` to `tests/known_bugs.txt` (the name is the function, `Class::function` in a Python class, or the TypeScript title); the fix removes the mark and the line together. The mark forms:

- Python: `@pytest.mark.xfail(strict=True, reason="bug #N: <reported error>")` on the test function or in its `parametrize`.
- Rust: `#[ignore = "bug #N"]`. `scripts/known_bugs_rust.py` runs these in the release build and expects each to fail. Do not put one in a test file that a CI step runs with `--ignored`.
- TypeScript: `test.fails(...)` (vitest) or `it.failing(...)` (jest), with `bug #N` in the title or in a comment on the line above.

A failing test for an open bug with the label `security` is never pushed before its fix. It lands in the same change as the fix; until then the test and the details stay on the issue in the private tracker.

`tests/test_known_bugs.py` checks marks and list against each other. The list is merged by union, so a merge can bring back a line that a fix removed: `python scripts/known_bugs.py drop-stale` removes the lines whose mark is gone and touches nothing else. Where a failing test is hard to produce, the issue gets the label `no-failing-test` and a one-line reason.

## The `Ragon-Tokens` and `Made-with: ragon` trailers

A commit whose change came from a Ragon task carries the git trailer `Made-with: ragon`, added with `scripts/as_team.py commit <team> -m MSG --made-with ragon` (once, last, after one blank line; any other value is refused). `--ragon-tokens N` (N >= 0, 0 allowed) adds `Ragon-Tokens: N`, the generated tokens Ragon spent on the change even when another model drove it; it goes before `Made-with`, and re-running replaces rather than duplicates either trailer.
These trailers are the only markers: the public curve reads them with `as_team.ragon_trailers(git, <range>)` (sha, tokens or None, made-with), and no commit names any other tool.

## Stand-ins and opt-ins

A test needs a stand-in for the agent (`FAKE_RAGON` in `test_night_shift.py`); only `test_ragon_slash_commands.py`, marked `installed_binary`, runs the built binary. A test needing a real path must opt in explicitly. Tests never write `/etc/avahi` or run sudo; `ragon-docs` tests never use the real `HOME`.
