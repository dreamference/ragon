"""The release marker and the after-merge trigger.

The marker (`~/.local/share/dreamference/messenger-live/blocking`) lists the open failures, one for
each messenger and each of the two runs (the nightly one of the published release, the one after a
merge); a patch release is not cut while it exists (the coordinator's morning check reads it). A
green run removes what it proved wrong: after a merge main's build has every fix, so it also answers
for the older release; the release's green says nothing of main, and only a nightly run ends the
failure of a nightly run that did not come. A run that only needs the owner (exit 3) leaves the
marker as it is.

The after-merge trigger runs every quarter hour: when origin/main has commits touching the bridges
(`ragon-rs/chat`, `ragon-rs/signal`) since the last tested commit, it waits until the installed `ragon`
was built from a checkout that contains them, then starts the suite's unit. The installed build is
known by its stamp (`~/.local/share/dreamference/ragon/build-key`), which hashes every file
under `ragon-rs/`: when the checkout's own build key equals the stamp, the installed `ragon` was built
from the checkout's HEAD, and that pair is remembered until the stamp changes. The stamp does not
hash the accounts service, which is Python: its commits count once the running service has them.
"""

from __future__ import annotations

import calendar
import contextlib
import hashlib
import json
import re
import subprocess
import sys
import time
from collections.abc import Callable, Collection, Iterator
from pathlib import Path
from typing import Any, Final

try:
    import fcntl
except ImportError:  # the check runs on Linux; its tests also load on Windows
    fcntl = None  # type: ignore[assignment]

from . import release, report

# The bridges, and what every answer of theirs goes through: the web server and the app-server
# (Codex and its patches), all in the installed build, and the accounts service, which is not.
WATCHED: Final = ("ragon-rs/chat", "ragon-rs/signal", "ragon-rs/web", "codex-patches")
ACCOUNTS: Final = "dreamference/accounts"
ACCOUNTS_UNIT: Final = "ragon-accounts.service"
# A run that proved nothing (exit neither 0 nor 1) is tried again after this long.
RETRY_AFTER_S: Final = 6 * 3600
TIME_FORMAT: Final = "%Y-%m-%dT%H:%M:%SZ"
SUITE_UNIT: Final = "ragon-messenger-live.service"
# A handler that is not told which run failed takes two failures this close (seconds) for one.
SAME_FAILURE_S: Final = 300
# The marks of ended runs are kept this long (seconds): their handler starts at once.
ENDED_KEPT_S: Final = 24 * 3600
# The nightly run is missed after this long without one (as in messenger_release_gate.py).
MISSED_AFTER_S: Final = 30 * 3600
# Names the repository whose variable holds the latest receipt; without the file nothing is sent.
RECEIPT_REPO: Final = "receipt-repo"
RECEIPT_VARIABLE: Final = "MESSENGER_LIVE_RECEIPT"
# A green that was handed over ends this long (seconds) after the box last stood by it. The
# quarter-hourly timer does that: one missed turn is allowed for, and the release job's own time.
LEASE_S: Final = 45 * 60
# The two machines' clocks may differ by this much (seconds).
CLOCKS_S: Final = 60
# The state files: when the last nightly run ended, when a missing one was last reported, until when
# a green that was handed over may be used, and that green's receipt while the box stands by it.
NIGHTLY_RUN: Final = "nightly-run"
SILENCE: Final = "silence"
LEASE: Final = "lease"
HANDED_OVER: Final = "handed-over"
# `source` of the build a run after a merge tests, and the two runs a failure can come from.
SOURCE_MERGED: Final = "installed (matched to the merge)"
NIGHTLY: Final = "nightly"
MERGED: Final = "after-merge"
# The marker's line with the open failures, which the next run reads.
OPEN: Final = "open: "
# The decision that starts the suite (see decide()).
RUN: Final = "run"


def _say(text: str) -> None:
    """Writes one line to the timer unit's journal, at once."""
    sys.stdout.write(text + "\n")
    sys.stdout.flush()


def state_dir() -> Path:
    """`~/.local/share/dreamference/messenger-live`: the marker and the trigger's state."""
    return Path.home() / ".local" / "share" / "dreamference" / "messenger-live"


def marker_path() -> Path:
    """The release marker: present while the last finished run had a bridge failure."""
    return state_dir() / "blocking"


@contextlib.contextmanager
def one_run(wait: bool = True) -> Iterator[bool]:
    """Waits until no other run is going: marker, reports and receipt are then the last run's.

    Without `wait` it gives False at once while another run is going.
    """
    state_dir().mkdir(parents=True, exist_ok=True)
    with (state_dir() / "run.lock").open("w") as lock:
        if fcntl is not None:
            try:
                fcntl.flock(lock, fcntl.LOCK_EX if wait else fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                yield False
                return
        yield True


def _ended_file(invocation: str) -> Path:
    return state_dir() / "ended" / (Path(invocation).name or "unnamed")


def mark_ended(invocation: str) -> None:
    """Notes that the run with this systemd invocation id reported itself to the end."""
    mark = _ended_file(invocation)
    mark.parent.mkdir(parents=True, exist_ok=True)
    for old in mark.parent.iterdir():
        if time.time() - old.stat().st_mtime > ENDED_KEPT_S:
            old.unlink(missing_ok=True)
    mark.touch()


def has_ended(invocation: str) -> bool:
    """Says whether that run, or for an unnamed one a run just now, has been reported."""
    try:
        age = time.time() - _ended_file(invocation).stat().st_mtime
    except OSError:
        return False
    return bool(invocation) or age < SAME_FAILURE_S


def _note(name: str, at: float) -> None:
    state_dir().mkdir(parents=True, exist_ok=True)
    (state_dir() / name).write_text(str(at))


def _noted(name: str) -> float | None:
    try:
        return float((state_dir() / name).read_text())
    except (OSError, ValueError):
        return None


def note_nightly_run() -> None:
    """Notes the time of a run that asked every messenger with the published release."""
    _note(NIGHTLY_RUN, time.time())


def note_silence() -> None:
    """Notes that a missing nightly run was reported; the run itself is still missing."""
    _note(SILENCE, time.time())


def nightly_missed() -> bool:
    """Says whether to report that the nightly run stayed away; the first call only starts the clock."""
    last = _noted(NIGHTLY_RUN)
    if last is None:
        note_nightly_run()
        return False
    return time.time() - max(last, _noted(SILENCE) or 0) > MISSED_AFTER_S


def hand_over(receipt: str) -> None:
    """Puts the receipt where the release reads it, when a repository is named for it.

    It is good for LEASE_S. Only a green of a named commit lets a release out, so only that one is
    kept and renewed (renew()); any other receipt ends the one before it here, whatever GitHub says.

    Raises:
        OSError: `gh` is not installed.
        subprocess.SubprocessError: GitHub did not take it.
    """
    kept = state_dir() / HANDED_OVER
    kept.unlink(missing_ok=True)
    try:
        repo = (state_dir() / RECEIPT_REPO).read_text().strip()
    except FileNotFoundError:
        return
    made = json.loads(receipt)
    until = time.time() + LEASE_S
    if made["exit_code"] == 0 and made["build"].get("commit"):
        # Before it is sent: a later run must know of it even when this one dies here.
        _note(LEASE, until)
        kept.write_text(receipt)
    made["valid_until"] = time.strftime(TIME_FORMAT, time.gmtime(until))
    subprocess.run(
        ["gh", "variable", "set", RECEIPT_VARIABLE, "--repo", repo],
        input=json.dumps(made),
        text=True,
        capture_output=True,
        check=True,
        timeout=60,
    )


def renew() -> None:
    """Stands by the green that was handed over for another LEASE_S, unless a run is going.

    Raises:
        OSError: `gh` is not installed.
        subprocess.SubprocessError: GitHub did not take it.
    """
    with one_run(wait=False) as free:
        kept = state_dir() / HANDED_OVER
        if free and kept.exists():
            hand_over(kept.read_text())


def wait_for_the_last_green_to_end() -> None:
    """Waits until no release can use the green handed over before this run.

    Taking it back can fail, and a release job that has begun may hold a copy. So nothing is asked,
    and no newer result exists, while the old one can still let a release out.
    """
    left = (_noted(LEASE) or 0) + CLOCKS_S - time.time()
    if left > 0:
        _say(f"waiting {left / 60:.0f} minutes: until then a release may use the last green result")
        time.sleep(min(left, LEASE_S + CLOCKS_S))


def stamp_path() -> Path:
    """The installed `ragon`'s build stamp, written by `ragon-admin codex build`."""
    return Path.home() / ".local" / "share" / "dreamference" / "ragon" / "build-key"


def installed_stamp() -> str | None:
    """The installed `ragon`'s build key, or None when nothing was built here."""
    try:
        return stamp_path().read_text().strip() or None
    except OSError:
        return None


def _open_failures() -> dict[str, dict[str, Any]]:
    """The marker's open failures, by run and messenger ("nightly telegram")."""
    try:
        lines = marker_path().read_text().splitlines()
    except FileNotFoundError:
        return {}
    for line in lines:
        if line.startswith(OPEN):
            found: dict[str, dict[str, Any]] = json.loads(line.removeprefix(OPEN))
            return found
    # A marker from before the list: one run's failures, and its build.
    build = dict(re.findall(r"^([^:\n]+): (.*)$", "\n".join(lines[1:]), re.MULTILINE))
    entry = {key: build.pop(key, "") for key in ("report", "failed", "at")}
    named = {part.split(":")[0].strip() for part in entry["failed"].split(";")}
    # A failure of the check itself names no messenger: it takes every one.
    names = named & set(report.MESSENGERS) or set(report.MESSENGERS)
    return {f"{_which_run(build)} {name}": {**entry, "build": build} for name in sorted(names)}


def _which_run(build: dict[str, str]) -> str:
    return MERGED if build.get("source") == SOURCE_MERGED else NIGHTLY


def _write_marker(failures: dict[str, dict[str, Any]]) -> None:
    lines = ["The live messenger test failed: no patch release until a green run."]
    for which, entry in failures.items():
        lines += ["", f"[{which}]"]
        lines += [f"{key}: {entry[key]}" for key in ("report", "failed", "at")]
        lines += [f"{key}: {value}" for key, value in sorted(entry["build"].items())]
    marker_path().parent.mkdir(parents=True, exist_ok=True)
    marker_path().write_text("\n".join([*lines, "", OPEN + json.dumps(failures)]) + "\n")


def update_marker(
    code: int,
    report_path: Path,
    failed: list[str],
    build: dict[str, str],
    proven: Collection[str] = (*report.MESSENGERS, report.HARNESS),
) -> str:
    """Updates the failure marker for a run's exit code.

    A bridge failure (exit 1) is added to the open ones, in the place of the same run's last failure
    of that messenger. A green run (exit 0) removes the failures of the messengers it proved; a run
    that only needs the owner (exit 3) proved nothing, so it leaves the marker as it was.

    Args:
        code: The run's exit code.
        report_path: The run's Markdown report.
        failed: The failed bridge checks, as `messenger: check`.
        build: What was tested (the installed build).
        proven: The messengers whose answers the run checked and found good, and `report.HARNESS`
            when the run asked every messenger and the check itself did not break.

    Returns:
        str: "set", "cleared" (no failure is open any more) or "kept".
    """
    before = _open_failures()
    which = _which_run(build)
    good = set(proven) & set(report.MESSENGERS) if code == 0 else set()
    # The check's own failure stands for every messenger: a whole green ends it, or a whole red,
    # whose own failures take its place.
    if report.HARNESS in proven and (code == 1 or good == set(report.MESSENGERS)):
        good.add(report.HARNESS)
    failures = {}
    for key, entry in before.items():
        run, name = key.split(" ", 1)
        answers_for = run == which or (which == MERGED and name != report.HARNESS)
        if not (name in good and answers_for):
            failures[key] = entry
    if code == 1:
        for name in sorted({check.split(":")[0] for check in failed}):
            failures[f"{which} {name}"] = {
                "report": str(report_path),
                "failed": "; ".join(c for c in failed if c.split(":")[0] == name),
                "at": time.strftime(TIME_FORMAT, time.gmtime()),
                "build": build,
            }
    if failures != before:
        if failures:
            _write_marker(failures)
        else:
            marker_path().unlink()
    if code == 1:
        return "set"
    return "cleared" if before and not failures else "kept"


def decide(
    state: dict[str, Any],
    changed: list[str],
    stamp: str | None,
    is_ancestor: Callable[[str, str], bool],
) -> tuple[str, str]:
    """What the trigger does now.

    Args:
        state: The trigger's state (`last_tested`, `installed`).
        changed: Commits on origin/main since `last_tested` that touch the bridges, newest first.
        stamp: The installed build's key.
        is_ancestor: `is_ancestor(a, b)` is true when commit `a` is in commit `b`'s history.

    Returns:
        tuple[str, str]: An action ("init", "idle", "wait" or "run") and why.
    """
    if not state.get("last_tested"):
        return "init", "first check: origin/main is the starting point"
    if not changed:
        return "idle", "no change to the bridges since the last tested commit"
    installed = state.get("installed") or {}
    if not stamp or installed.get("key") != stamp:
        return "wait", "the installed ragon was not built from a commit of this checkout yet"
    if not is_ancestor(changed[0], installed["commit"]):
        return (
            "wait",
            f"the installed ragon ({installed['commit'][:12]}) predates {changed[0][:12]}",
        )
    return "run", f"{len(changed)} bridge commit(s) up to {changed[0][:12]} are installed"


def tried_lately(state: dict[str, Any], changed: list[str]) -> bool:
    """Says whether these commits had a run in the last hours that proved nothing."""
    last = state.get("last_run") or {}
    if last.get("status") in (0, 1) or last.get("commits") != changed:
        return False
    at = calendar.timegm(time.strptime(last["at"], TIME_FORMAT))
    return time.time() - at < RETRY_AFTER_S


class AfterMerge:
    """The quarter-hourly check against one checkout (the main one)."""

    def __init__(self, repo: Path) -> None:
        """Remembers the checkout and where the state is kept."""
        self.repo = repo
        self.state_file = state_dir() / "after-merge.json"

    def git(self, *args: str, check: bool = True) -> subprocess.CompletedProcess[str]:
        """Runs git in the checkout."""
        return subprocess.run(
            ["git", "-C", str(self.repo), *args],
            capture_output=True,
            text=True,
            check=check,
            timeout=300,
        )

    def is_ancestor(self, older: str, newer: str) -> bool:
        """True when `older` is in `newer`'s history."""
        return self.git("merge-base", "--is-ancestor", older, newer, check=False).returncode == 0

    def checkout_key(self) -> str | None:
        """The checkout's own build key, computed by its package (the builder's `build_key`)."""
        code = (
            "import sys; sys.path.insert(0, sys.argv[1]); "
            "from dreamference.runner.codex_branded_builder import CodexBrandedBuilder as B; "
            "print(B.build_key() or '')"
        )
        python = self.repo / ".venv" / "bin" / "python"
        done = subprocess.run(
            [str(python), "-I", "-c", code, str(self.repo)],
            capture_output=True,
            text=True,
            check=False,
            timeout=300,
            cwd=self.repo,
        )
        if done.returncode != 0:
            return None
        return done.stdout.strip() or None

    def accounts_service_has(self, commit: str) -> bool:
        """Says whether the running accounts service was started from that commit's program files."""
        try:
            shown = subprocess.run(
                [
                    "systemctl",
                    "--user",
                    "show",
                    ACCOUNTS_UNIT,
                    "--timestamp=unix",
                    "--property=ExecStart",
                    "--property=ExecMainStartTimestamp",
                ],
                capture_output=True,
                text=True,
                check=True,
                timeout=30,
            ).stdout
            python = re.search(r"^ExecStart=.*?path=(\S+) ;", shown, re.MULTILINE)
            started = re.search(r"^ExecMainStartTimestamp=@(\d+)", shown, re.MULTILINE)
            if python is None or started is None:
                return False
            code = f"import {ACCOUNTS.replace('/', '.')} as a; print(a.__path__[0])"
            folder = subprocess.run(
                [python[1], "-P", "-c", code],
                capture_output=True,
                text=True,
                check=True,
                timeout=60,
                cwd=Path.home(),
            ).stdout.strip()
            running = {}
            for path in Path(folder).rglob("*.py"):
                if path.stat().st_ctime > float(started[1]):
                    return False
                data = path.read_bytes()
                blob = hashlib.sha1(b"blob %d\0" % len(data) + data, usedforsecurity=False)
                running[path.relative_to(folder).as_posix()] = blob.hexdigest()
        except (OSError, subprocess.SubprocessError):
            return False
        listed = self.git("ls-tree", "-r", f"{commit}:{ACCOUNTS}", check=False).stdout
        rows = (line.split("\t", 1) for line in listed.splitlines())
        wanted = {path: meta.split()[2] for meta, path in rows if path.endswith(".py")}
        return bool(wanted) and running == wanted

    def commits(self, last: str | None, target: str, *paths: str) -> list[str]:
        """The commits after `last` up to `target` that touch these paths, newest first."""
        if not last:
            return []
        return self.git("log", "--format=%H", f"{last}..{target}", "--", *paths).stdout.split()

    def load(self) -> dict[str, Any]:
        """The saved state, or an empty one."""
        try:
            state: dict[str, Any] = json.loads(self.state_file.read_text())
            return state
        except (OSError, ValueError):
            return {}

    def save(self, state: dict[str, Any]) -> None:
        """Saves the state."""
        self.state_file.parent.mkdir(parents=True, exist_ok=True)
        self.state_file.write_text(json.dumps(state, indent=1) + "\n")

    def check(self, start_suite: Callable[[], int]) -> int:
        """One check: fetch, note the installed build, and run the suite when it is due.

        Args:
            start_suite: Runs the suite (its unit) and returns its exit status.

        Returns:
            int: 0, or the suite's status when it ran.
        """
        if self.git("fetch", "--quiet", "origin", "main", check=False).returncode != 0:
            _say("⚠️ git fetch failed; trying again at the next check")
            return 0
        target = self.git("rev-parse", "origin/main").stdout.strip()
        state = self.load()
        stamp = installed_stamp()
        if stamp and stamp == self.checkout_key():
            head = self.git("rev-parse", "HEAD").stdout.strip()
            state["installed"] = {"key": stamp, "commit": head}
        last = state.get("last_tested")
        changed = self.commits(last, target, *WATCHED)
        accounts = self.commits(state.get("last_accounts") or last, target, ACCOUNTS)
        built = (state.get("installed") or {}).get("commit")
        if accounts:
            if built and self.is_ancestor(accounts[0], built) and self.accounts_service_has(built):
                changed += [commit for commit in accounts if commit not in changed]
                accounts = []
            else:
                _say(f"after-merge: {ACCOUNTS_UNIT} does not run {accounts[0][:12]} yet")
                # They stay untested, whatever is tested now.
                state["last_accounts"] = state.get("last_accounts") or last
        action, why = decide(state, changed, stamp, self.is_ancestor)
        if action == RUN and tried_lately(state, changed):
            action, why = (
                "wait",
                "the last run of these commits proved nothing; again in some hours",
            )
        _say(f"after-merge: {action}: {why}")
        tested = action in ("init", "idle")
        if action == RUN:
            state_dir().mkdir(parents=True, exist_ok=True)
            (state_dir() / release.USE_INSTALLED).write_text(
                "the installed build matches the merge\n"
            )
            status = start_suite()
            tested = status in (0, 1)
            state["last_run"] = {
                "at": time.strftime(TIME_FORMAT, time.gmtime()),
                "commits": changed,
                "status": status,
            }
        if tested:
            state["last_tested"] = target
            if not accounts:
                state["last_accounts"] = target
        state["checked"] = time.strftime(TIME_FORMAT, time.gmtime())
        self.save(state)
        return 0 if action != RUN else state["last_run"]["status"]
