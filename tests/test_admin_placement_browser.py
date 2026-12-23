"""Admin > Nodes: whether a node takes new sessions, set on the page in a real browser.

The primary serves the candidate's own `ragon web serve` and runs this checkout's real `ragon-admin`.
A second node is paired with it but switched off: `ssh` to it fails. The rule is the primary's own,
so the page can set it all the same. After each change the page is loaded again, and the rule is read
where the primary's gate reads it.

Draining a node is not tested here: the page does not offer it yet.

Gated like tests/test_accounts_page_browser.py (RAGON_E2E_RAGON, RAGON_E2E_PLAYWRIGHT_DIR,
RAGON_E2E_REQUIRE=1).
"""

import json
import os
import subprocess
from pathlib import Path

import pytest

from dreamference.vllm_server.model_gate_settings import GATE_DIR_REL, GateSettings
from tests.test_accounts_page_browser import NODE, PASSWORD, PLAYWRIGHT_DIR
from tests.test_admin_support_bundle_browser import NODE_ID as PRIMARY
from tests.test_admin_support_bundle_browser import admin_node
from tests.test_admin_support_bundle_browser import pytestmark as linux_browser_marks

pytestmark = linux_browser_marks

DRIVER = Path(__file__).with_name("admin_placement_driver.js")
MEMBER = "22222222-3333-4444-8555-666666666666"


@pytest.fixture
def primary(tmp_path):
    with admin_node(tmp_path, commands={"ssh": "#!/bin/sh\nexit 255\n"}) as served:
        paired = served["home"] / ".config" / "dreamference" / "nodes"
        paired.mkdir()
        record = {"node": MEMBER, "name": "Attic", "user": "sample", "address": "127.0.0.1"}
        (paired / f"{MEMBER}.json").write_text(json.dumps({**record, "address_fixed": True}))
        yield served


def _shown(primary, accepts=""):
    """The boxes the page shows, after it set the second node's to `accepts` if that is given."""
    env = dict(
        os.environ,
        BASE=primary["base"],
        USER="alice",
        PASSWORD=PASSWORD,
        NODE_ID=MEMBER,
        ACCEPTS=accepts,
        NODE_PATH=str(Path(PLAYWRIGHT_DIR) / "node_modules"),
    )
    done = subprocess.run(
        [NODE, str(DRIVER)], env=env, capture_output=True, text=True, timeout=180, check=False
    )
    assert done.returncode == 0, done.stderr[-3000:]
    seen = json.loads(done.stdout.strip().splitlines()[-1])
    assert "error" not in seen, seen
    return seen["rows"]


def test_a_node_stops_and_resumes_taking_sessions_from_the_page(primary):
    gate = GateSettings(primary["home"] / GATE_DIR_REL)
    assert _shown(primary) == {PRIMARY: True, MEMBER: True}
    assert gate.applied_rules() == {}

    assert _shown(primary, "false") == {PRIMARY: True, MEMBER: False}
    rules = gate.applied_rules()
    assert rules[MEMBER]["accepts"] is False
    assert rules.get(PRIMARY, {}).get("accepts", True) is True

    assert _shown(primary, "true") == {PRIMARY: True, MEMBER: True}
    assert gate.applied_rules().get(MEMBER, {}).get("accepts", True) is True
