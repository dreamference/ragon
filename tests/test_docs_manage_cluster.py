"""The admin's page of the FrontDoor says what the code does (R60)."""

from __future__ import annotations

import json
import re
from pathlib import Path
from typing import Final

import pytest

from dreamference.config.admin_settings import SECTIONS
from dreamference.node import node_pool_check, node_self_test, node_verdict
from dreamference.node.group_endpoint import node_state, node_states
from dreamference.node.group_endpoint.placement import DEFAULT_USER_SESSIONS
from dreamference.node.group_endpoint.placement_limits import PlacementLimits

REPO: Final[Path] = Path(__file__).resolve().parents[1]
PAGE: Final[str] = "docs/nodes/manage-cluster.md"
LABELS: Final[Path] = REPO / "desktop/ui/src/admin/pages/nodes/table/text.ts"
CONTRACT: Final[Path] = REPO / "contracts/admin-api/nodes-page.json"
WORDS: Final[dict[int, str]] = {2: "two", 3: "three"}
POINTERS: Final[tuple[str, ...]] = (
    "docs/nodes/overview.md",
    "docs/nodes/one-address.md",
    "docs/nodes/troubleshooting.md",
)


def _page() -> str:
    """The page as one line, so a sentence is found wherever it wraps."""
    return " ".join((REPO / PAGE).read_text(encoding="utf-8").split())


def _section(anchor: str) -> str:
    text = (REPO / PAGE).read_text(encoding="utf-8")
    return text.split(f"{{#{anchor}}}", 1)[1].split("\n## ", 1)[0]


def _label(key: str) -> str:
    """One word of the Nodes page, as its own text file has it."""
    found = re.search(rf'^ +"?{re.escape(key)}"?: "([^"]+)",$', LABELS.read_text("utf-8"), re.M)
    assert found, key
    return found.group(1)


def test_each_state_of_the_nodes_page_is_explained_under_its_own_name() -> None:
    states = json.loads(CONTRACT.read_text(encoding="utf-8"))["states"]
    rows = re.findall(r"^\| \*\*([^*]+)\*\* \|", _section("states"), re.M)
    assert rows == [_label(state) for state in ("ready", *states[1:])]


@pytest.mark.parametrize(
    "key", ["state", "version", "sessions", "cap", "lastError", "drain", "undrain", "userCap"]
)
def test_the_page_uses_the_labels_of_the_admin_view(key: str) -> None:
    assert f"**{_label(key)}**" in _page()


def test_each_reason_for_holding_a_node_out_has_an_answer() -> None:
    rows = re.findall(r"^\| (`.+?) \|", _section("held-out"), re.M)
    reasons = {word for row in rows for word in re.findall(r"`([a-z]+)`", row)}
    assert reasons == {
        node_verdict.VERSION,
        node_verdict.MODEL,
        node_verdict.BUILD,
        node_verdict.GENERATION,
        node_verdict.SPEED,
    }


def test_the_numbers_are_the_ones_the_primary_uses() -> None:
    page = _page()
    assert f"checks each node every {node_states.EVERY_S:.0f} seconds" in page
    assert f"after {WORDS[node_state.MISSES_TO_DOWN]} failed checks" in page
    assert f"again after {WORDS[node_state.CHECKS_TO_READY]} good ones" in page
    assert node_self_test.FLOOR == 0.5
    assert "at least half as fast as the primary's own model" in page
    assert f"next test is {node_pool_check.AGAIN_S / 60:.0f} minutes later at the earliest" in page
    assert f"waits for {WORDS[int(PlacementLimits().interactive_wait_s / 60)]} minutes" in page
    assert f"the default: {DEFAULT_USER_SESSIONS} in a cluster" in page


def test_the_page_quotes_what_a_second_check_says() -> None:
    said = re.findall(r'only says "([^"]+)"', _page())
    source = Path(node_pool_check.__file__).read_text(encoding="utf-8")
    assert said
    assert f'"{said[0]}\\n"' in source


def test_the_setting_for_agent_runs_exists_and_no_feature_uses_it_yet() -> None:
    """When a feature starts its runs from the queue, this fails: say on the page what counts."""
    assert "`maxAgentRuns`" in _page()
    assert "maxAgentRuns" in {field.name for field in SECTIONS["server"]}
    own = REPO / "dreamference/node/agent_runs"
    users = [
        path
        for path in (REPO / "dreamference").rglob("*.py")
        if own not in path.parents and "AgentRunQueue" in path.read_text(encoding="utf-8")
    ]
    assert ("No feature of this version uses it yet" in _page()) == (not users), users


@pytest.mark.parametrize("path", POINTERS)
def test_the_other_node_pages_lead_to_it(path: str) -> None:
    assert "(manage-cluster.md" in (REPO / path).read_text(encoding="utf-8")
