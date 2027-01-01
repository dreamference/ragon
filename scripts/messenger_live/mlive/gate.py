"""The release marker and the after-merge trigger.

The marker (`~/.local/share/dreamference/messenger-live/blocking`) is written by every run with a
bridge failure and removed by the next green run; a patch release is not cut while it exists
(the coordinator's morning check reads it). A run that only needs the owner (exit 3) leaves it as
it is.

The after-merge trigger runs every quarter hour: when origin/main has commits touching the bridges
(`ragon-rs/chat`, `ragon-rs/signal`) since the last tested commit, it waits until the installed `ragon`
was built from a checkout that contains them, then starts the suite's unit. The installed build is
known by its stamp (`~/.local/share/dreamference/ragon/build-key`), which hashes every file
under `ragon-rs/`: when the checkout's own build key equals the stamp, the installed `ragon` was built
from the checkout's HEAD, and that pair is remembered until the stamp changes.
"""

from __future__ import annotations

import calendar
import contextlib
import json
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

# The bridges, and what every answer of theirs goes through: the web server, the accounts service
# and the app-server (Codex and its patches).
WATCHED: Final = (
    "ragon-rs/chat",
    "ragon-rs/signal",
    "ragon-rs/web",
    "dreamference/accounts",
    "codex-patches",
)
# A run that proved nothing (exit neither 0 nor 1) is tried again after this long.
RETRY_AFTER_S: Final = 6 * 3600
TIME_FORMAT: Final = "%Y-%m-%dT%H:%M:%SZ"
SUITE_UNIT: Final = "ragon-messenger-live.service"
# A handler that is not told which run failed takes two failures this close (seconds) for one.
SAME_FAILURE_S: Final = 300
# The marks of ended runs are kept this long (seconds): their handler starts at once.
ENDED_KEPT_S: Final = 24 * 3600
# The nightly run is missed after this long without a whole run (as in messenger_release_gate.py).
MISSED_AFTER_S: Final = 30 * 3600
# Names the repository whose variable holds the latest receipt; without the file nothing is sent.
RECEIPT_REPO: Final = "receipt-repo"
RECEIPT_VARIABLE: Final = "MESSENGER_LIVE_RECEIPT"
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
def one_run() -> Iterator[None]:
    """Waits until no other run is going: marker, reports and receipt are then the last run's."""
    state_dir().mkdir(parents=True, exist_ok=True)
    with (state_dir() / "run.lock").open("w") as lock:
        if fcntl is not None:
            fcntl.flock(lock, fcntl.LOCK_EX)
        yield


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


def note_whole_run() -> None:
    """Notes the time of a run that asked every messenger, or of the report that none came."""
    state_dir().mkdir(parents=True, exist_ok=True)
    (state_dir() / "whole-run").write_text(str(time.time()))


def nightly_missed() -> bool:
    """Says whether the nightly run stayed away; the first call only starts the clock."""
    try:
        last = float((state_dir() / "whole-run").read_text())
    except (OSError, ValueError):
        note_whole_run()
        return False
    return time.time() - last > MISSED_AFTER_S


def hand_over(receipt: str) -> None:
    """Puts the receipt where the release reads it, when a repository is named for it.

    Raises:
        OSError: `gh` is not installed.
        subprocess.SubprocessError: GitHub did not take it.
    """
    try:
        repo = (state_dir() / RECEIPT_REPO).read_text().strip()
    except FileNotFoundError:
        return
    subprocess.run(
        ["gh", "variable", "set", RECEIPT_VARIABLE, "--repo", repo],
        input=receipt,
        text=True,
        capture_output=True,
        check=True,
        timeout=60,
    )


def stamp_path() -> Path:
    """The installed `ragon`'s build stamp, written by `ragon-admin codex build`."""
    return Path.home() / ".local" / "share" / "dreamference" / "ragon" / "build-key"


def installed_stamp() -> str | None:
    """The installed `ragon`'s build key, or None when nothing was built here."""
    try:
        return stamp_path().read_text().strip() or None
    except OSError:
        return None


def _still_unproven(marker: str, proven: Collection[str]) -> bool:
    """Says whether the marker names a failure of a messenger that is not among the `proven` ones."""
    line = next((x for x in marker.splitlines() if x.startswith("failed: ")), "")
    named = {part.split(":")[0].strip() for part in line.removeprefix("failed: ").split(";")}
    # A failure of the check itself names no messenger: it takes every one.
    failed = named & set(report.MESSENGERS) or set(report.MESSENGERS)
    return not failed <= set(proven)


def update_marker(
    code: int,
    report_path: Path,
    failed: list[str],
    build: dict[str, str],
    proven: Collection[str] = report.MESSENGERS,
) -> str:
    """Updates the failure marker for a run's exit code.

    Writes the marker on a bridge failure (exit 1) and removes it on a green run (exit 0); a run
    that only needs the owner (exit 3) proved nothing, so it leaves the marker as it was. So does a
    green run that did not check a messenger the marker names.

    Args:
        code: The run's exit code.
        report_path: The run's Markdown report.
        failed: The failed bridge checks, as `messenger: check`.
        build: What was tested (the installed build).
        proven: The messengers whose answers the run checked and found good.

    Returns:
        str: "set", "cleared" or "kept".
    """
    marker = marker_path()
    if code == 1:
        marker.parent.mkdir(parents=True, exist_ok=True)
        lines = [
            "The live messenger test failed: no patch release until a green run.",
            f"report: {report_path}",
            f"failed: {'; '.join(failed)}",
            f"at: {time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime())}",
        ]
        lines += [f"{key}: {value}" for key, value in sorted(build.items())]
        marker.write_text("\n".join(lines) + "\n")
        return "set"
    if code == 0 and marker.exists() and not _still_unproven(marker.read_text(), proven):
        marker.unlink()
        return "cleared"
    return "kept"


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
        changed = (
            self.git("log", "--format=%H", f"{last}..{target}", "--", *WATCHED).stdout.split()
            if last
            else []
        )
        action, why = decide(state, changed, stamp, self.is_ancestor)
        if action == RUN and tried_lately(state, changed):
            action, why = (
                "wait",
                "the last run of these commits proved nothing; again in some hours",
            )
        _say(f"after-merge: {action}: {why}")
        if action in ("init", "idle"):
            state["last_tested"] = target
        elif action == RUN:
            state_dir().mkdir(parents=True, exist_ok=True)
            (state_dir() / release.USE_INSTALLED).write_text(
                "the installed build matches the merge\n"
            )
            status = start_suite()
            if status in (0, 1):
                state["last_tested"] = target
            state["last_run"] = {
                "at": time.strftime(TIME_FORMAT, time.gmtime()),
                "commits": changed,
                "status": status,
            }
        state["checked"] = time.strftime(TIME_FORMAT, time.gmtime())
        self.save(state)
        return 0 if action != RUN else state["last_run"]["status"]
