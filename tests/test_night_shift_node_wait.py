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


@pytest.mark.xfail(
    strict=True,
    reason="bug #1336: ragon exec ends after 600 s without its node, so the task fails or is committed half done",
)
def test_a_task_turn_waits_for_an_absent_node_without_a_limit(
    setup,  # noqa: F811 - the imported fixture
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    monkeypatch.delenv(WAIT_ENV, raising=False)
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

    # 0 is the value with which `ragon exec` waits for its node without a limit.
    assert seen.read_text(encoding="utf-8") == "0"
