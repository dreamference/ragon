"""The drill of runs/4925.sh counts a run only when its test ran and passed."""

import re
import subprocess
from pathlib import Path

import pytest

SCRIPT = Path(__file__).resolve().parents[1] / "runs" / "4925.sh"
LOCK = "a_service_holds_its_lock_while_it_runs"
GREEN = f"test {LOCK} ... ok"


def _drill(tmp_path: Path, crate: str) -> subprocess.CompletedProcess[str]:
    """Run the script's own `drill` with `crate` in the place of cargo."""
    drill = re.search(r"^drill\(\) \{\n.*?^\}\n", SCRIPT.read_text(), re.M | re.S)
    assert drill
    text = f"lock={LOCK}\nwork={tmp_path}\ncrate() {{\n{crate}\n}}\n{drill[0]}drill\n"
    return subprocess.run(["bash", "-c", text], capture_output=True, text=True, check=False)


def test_twenty_green_runs_pass(tmp_path):
    done = _drill(tmp_path, f'echo "{GREEN}"')
    assert done.returncode == 0, done.stdout
    assert done.stdout.count(GREEN) == 20


@pytest.mark.parametrize(
    "crate",
    [
        # The filter matches nothing: cargo ends with 0 all the same.
        'echo "running 0 tests"',
        # It matched once and never again.
        f'[ -e "$work/ran" ] && return; touch "$work/ran"; echo "{GREEN}"',
        f'echo "test {LOCK} ... ignored"',
    ],
)
def test_a_run_without_its_test_fails_the_drill(tmp_path, crate):
    done = _drill(tmp_path, crate)
    assert done.returncode != 0
    assert "of 20" in done.stdout


def test_a_failed_run_fails_the_drill(tmp_path):
    done = _drill(tmp_path, f'echo "test {LOCK} ... FAILED"; return 101')
    assert done.returncode != 0
