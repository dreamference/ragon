"""The Admin UI's typed route table and request builder match the server registry."""

import json
import re
import shutil
import subprocess
import sys
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[1]
PLACEHOLDER = re.compile(r"\{(\w+)\}")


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


@pytest.mark.skipif(shutil.which("node") is None, reason="node is not installed")
def test_the_production_builder_emits_registered_wire_addresses_and_bodyless_deletes():
    found = shutil.which("node")
    assert found is not None
    node = str(Path(found).resolve())
    supports_typescript = "typeof require('node:module').stripTypeScriptTypes === 'function'"
    support = subprocess.run(
        [node, "-e", f"process.exit({supports_typescript} ? 0 : 1)"],
        capture_output=True,
        check=False,
    )
    if support.returncode != 0:
        pytest.skip("Node lacks the built-in TypeScript stripper")
    driver = ROOT / "scripts/qa/web_browser_admin_rest_drive.mjs"
    out = subprocess.run(
        [node, str(driver), "--inspect-routes", str(ROOT)],
        capture_output=True,
        text=True,
        check=True,
    ).stdout
    payload = json.loads(out)
    operations = json.loads((ROOT / "ragon-rs/web/admin-rest.json").read_text(encoding="utf-8"))

    assert payload["prefix"] == "/api/admin/v1"
    built = payload["built"]
    assert set(built) == {op["id"] for op in operations}

    substitutions = {
        "nodeId": "11111111-1111-4111-8111-111111111111",
        "list": "node.list",
        "id": "item-1",
    }
    for op in operations:
        req = built[op["id"]]
        expected_path = PLACEHOLDER.sub(
            lambda m: substitutions.get(m.group(1), "item-1"), op["path"]
        )
        assert req["method"] == op["method"], op["id"]
        assert req["url"] == f"/api/admin/v1{expected_path}", op["id"]
        if op["method"] == "DELETE":
            assert "body" not in req, op["id"]

    assert payload["querySample"]["url"] == (
        "/api/admin/v1/nodes/11111111-1111-4111-8111-111111111111"
        "/membership/status?name=box-a&name=box-b"
    )
