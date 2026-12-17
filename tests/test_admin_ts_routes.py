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
    operations = json.loads((ROOT / "ragon-rs/web/admin-rest.json").read_text(encoding="utf-8"))

    assert [o["id"] for o in operations if o["method"] == "DELETE" and "requestBody" in o] == []


def test_no_read_takes_a_secret_that_would_end_up_in_its_address():
    operations = json.loads((ROOT / "ragon-rs/web/admin-rest.json").read_text(encoding="utf-8"))
    policy = json.loads((ROOT / "ragon-rs/web/policy.json").read_text(encoding="utf-8"))
    actions = policy["adminActions"]["actions"]

    assert [
        o["id"]
        for o in operations
        if o["method"] == "GET"
        and any(
            "secret" in str(kind) for kind in actions.get(o["id"], {}).get("inputs", {}).values()
        )
    ] == []
