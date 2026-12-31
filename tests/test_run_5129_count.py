"""runs/5129.sh states how many cases it runs: that number follows the tests it selects (#6814)."""

import re
import shlex
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]


def test_the_executor_gate_script_expects_every_case_it_selects() -> None:
    script = (ROOT / "runs/5129.sh").read_text(encoding="utf-8").replace("\\\n", " ")
    call = re.search(r"^run_pytest (.+)$", script, re.MULTILINE)
    assert call, "runs/5129.sh no longer calls run_pytest"
    expected, *selection = shlex.split(call.group(1))

    collected = subprocess.run(
        [
            sys.executable,
            "-m",
            "pytest",
            "--collect-only",
            "-q",
            "-p",
            "no:cacheprovider",
            *selection,
        ],
        cwd=ROOT,
        capture_output=True,
        text=True,
        timeout=120,
    )

    assert collected.returncode == 0, collected.stdout + collected.stderr
    cases = [line for line in collected.stdout.splitlines() if "::" in line]
    assert int(expected) == len(cases)
