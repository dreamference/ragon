"""A Night Shift task's `ragon exec` turn waits for its node instead of giving up (tracker #1336)."""

import sys
import time
from pathlib import Path

import pytest
from test_night_shift import queue, setup, write_ragon_standin  # noqa: F401 - fixture

from dreamference.night_shift import NightShiftSettings, NightShiftTaskRun

WAIT_ENV = "DREAMFERENCE_RAGON_NETWORK_WAIT"

# A `ragon` that only records what it was told about waiting for the node.
RECORDING_RAGON = """#!{python}
import os, pathlib
pathlib.Path({seen!r}).write_text(os.environ.get({name!r}, "unset"), encoding="utf-8")
"""


@pytest.mark.parametrize(
    ("given", "expected"),
    # 0 is the value with which `ragon exec` waits for its node without a limit; the owner's own
    # setting of the variable is kept.
    [(None, "0"), ("900", "900")],
)
def test_a_task_turn_waits_for_an_absent_node_without_a_limit(
    setup,  # noqa: F811 - the imported fixture
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    given: str | None,
    expected: str,
) -> None:
    monkeypatch.delenv(WAIT_ENV, raising=False)
    if given:
        monkeypatch.setenv(WAIT_ENV, given)
    seen = tmp_path / "wait.txt"
    binaries = tmp_path / "recording"
    binaries.mkdir()
    ragon = write_ragon_standin(
        binaries, RECORDING_RAGON.format(python=sys.executable, seen=str(seen), name=WAIT_ENV)
    )
    record = queue(setup["night"], setup["repo"])
    run = NightShiftTaskRun(
        setup["night"], record, NightShiftSettings({}), str(ragon), deadline=time.time() + 60
    )
    run.worktree.mkdir(parents=True)

    assert run._exec("Add hello.txt", resume=False) == "ok"

    assert seen.read_text(encoding="utf-8") == expected


def test_a_task_from_another_machine_waits_too(
    setup,  # noqa: F811 - the imported fixture
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """Its sandbox gets a list of variables of its own, not the runner's environment."""
    monkeypatch.delenv(WAIT_ENV, raising=False)
    record = queue(setup["night"], setup["repo"])
    run = NightShiftTaskRun(
        setup["night"], record, NightShiftSettings({}), str(setup["ragon"]), deadline=0
    )
    run.remote = True
    asked: list[dict[str, str]] = []

    def sandbox(command: list[str], extra_env: dict[str, str]) -> list[str]:
        asked.append(extra_env)
        return [sys.executable, "-c", ""]

    monkeypatch.setattr(run, "remote_sandbox", sandbox)
    run.worktree.mkdir(parents=True)
    run._exec("Add hello.txt", resume=False)

    assert asked == [{WAIT_ENV: "0"}]
