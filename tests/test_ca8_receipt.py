"""Invoke the CA8 receipt script through the build host's pytest runner."""

import os
import subprocess
import sys
from pathlib import Path


def test_ca8_receipt():
    script = Path(__file__).resolve().parents[1] / "runs" / "911.sh"
    run = subprocess.run(
        [script], env={**os.environ, "PYTHON": sys.executable}, check=True,
        text=True, stdout=subprocess.PIPE,
    )
    print(run.stdout, end="")
    assert run.stdout.splitlines()[-1].startswith("RUN-RESULT issue=911 result=PASS ")
