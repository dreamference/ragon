"""The Admin UI's typed route table is the registry's, unedited."""

import json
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


def test_the_builder_may_treat_every_delete_as_bodyless():
    operations = json.loads((ROOT / "ragon-rs/web/admin-rest.json").read_text())

    assert [o["id"] for o in operations if o["method"] == "DELETE" and "requestBody" in o] == []
