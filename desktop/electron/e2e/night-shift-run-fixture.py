"""Run the real ragon-admin Night Shift CLI with a deterministic worker and no model."""

import runpy
import sys
from unittest.mock import patch

from dreamference.night_shift import NightShiftRunner, NightShiftTaskRun
from dreamference.night_shift.night_shift_task_run import DONE


def finish_edit(run: NightShiftTaskRun, _prompt: str, *, resume: bool) -> str:
    """Stand in for model inference by editing the disposable task worktree."""
    assert not resume
    (run.worktree / "example.txt").write_text("Revised by Night Shift.\n", encoding="utf-8")
    run.last_message_path.parent.mkdir(parents=True, exist_ok=True)
    run.last_message_path.write_text(
        "Revised the example in its Night Shift worktree.\n", encoding="utf-8"
    )
    return DONE


def commit_fixture(run: NightShiftTaskRun, message: str, identity: list[str]) -> tuple[str, str]:
    """Commit in the hook-free test repository without a platform sandbox."""
    code, output = run._git(run.worktree, *identity, "commit", "-m", message)
    return (DONE if code == 0 else "failed"), output


if __name__ == "__main__":
    sys.argv = sys.argv[1:]
    with (
        patch.object(NightShiftRunner, "host_refusal", return_value=None),
        patch.object(NightShiftRunner, "start_blocker", return_value=None),
        patch.object(
            NightShiftRunner.host,
            "metrics",
            return_value={"kv_pool": 0.0, "running": 0.0, "served": 0.0},
        ),
        patch.object(NightShiftTaskRun, "_exec", finish_edit),
        patch.object(NightShiftTaskRun, "commit_in_sandbox", commit_fixture),
    ):
        runpy.run_path(sys.argv[0], run_name="__main__")
