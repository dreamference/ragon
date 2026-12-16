"""The Admin UI's typed route table is the registry's, unedited."""

import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]


def test_the_generated_route_table_is_current():
    script = ROOT / "scripts/gen_admin_rest_ts.py"
    result = subprocess.run(
        [sys.executable, str(script), "--check"], capture_output=True, text=True, check=False
    )

    assert result.returncode == 0, result.stdout + result.stderr
