"""`runs/4463.sh`: its last line and exit code are what the run planner reads."""

import os
import subprocess
import sys
from pathlib import Path

import pytest

SCRIPT = Path(__file__).resolve().parent.parent / "runs" / "4463.sh"


@pytest.mark.skipif(os.name == "nt", reason="a bash script")
@pytest.mark.parametrize(("works", "result", "code"), [(True, "PASS", 0), (False, "FAIL", 1)])
def test_the_run_reports_its_result_on_the_last_line(tmp_path, works, result, code):
    broken = tmp_path / "python"
    broken.write_text("#!/bin/sh\necho 'no tests ran'\nexit 0\n", encoding="utf-8")
    broken.chmod(0o755)
    environment = {
        **os.environ,
        "RUN_PYTHON": sys.executable if works else str(broken),
        "RUN_HEAD": "abc123",
        "RUN_PLATFORM": "linux",
    }
    done = subprocess.run(
        ["bash", str(SCRIPT)], env=environment, capture_output=True, text=True, timeout=300
    )
    last = done.stdout.splitlines()[-1]
    assert last == (
        f"RUN-RESULT issue=4463 result={result} platform=linux head=abc123 needs=none"
    ), done.stdout
    assert done.returncode == code
