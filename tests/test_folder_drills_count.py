"""The workflows that run the folder drills of a Windows node expect as many as there are.

Both run every test of ragon-rs/supervisor/tests/folder_drills.rs and then ask the result line for a
number, so that a run that finds none is no success. A drill more or less has to change that number.
"""

import re
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parent.parent
DRILLS = ROOT / "ragon-rs/supervisor/tests/folder_drills.rs"
WORKFLOWS = ROOT / ".github/workflows"


@pytest.mark.parametrize(
    ("workflow", "asked"),
    [
        (
            "windows.yml",
            r"--test folder_drills -- --include-ignored .*\n\s*grep -q \"\^test result: ok\. (\d+) passed\"",
        ),
        (
            "windows-node-folders.yml",
            r"counted \"(\d+) passed; 0 failed; 0 ignored\" --test folder_drills -- --include-ignored",
        ),
    ],
)
def test_a_workflow_expects_every_folder_drill(workflow, asked):
    drills = len(re.findall(r"^#\[test\]$", DRILLS.read_text(encoding="utf-8"), re.MULTILINE))
    assert drills > 0
    expected = re.findall(asked, (WORKFLOWS / workflow).read_text(encoding="utf-8"))
    assert expected == [str(drills)]
