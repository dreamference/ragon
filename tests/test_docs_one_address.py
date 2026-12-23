"""The user page of the FrontDoor says what the code does, and no page contradicts it (R60)."""

from __future__ import annotations

import re
from pathlib import Path
from typing import Final

import pytest

from dreamference.node.group_endpoint.errors import GroupEndpointError
from dreamference.node.group_endpoint.placement import DEFAULT_USER_SESSIONS
from dreamference.node.group_endpoint.placement_limits import PlacementLimits
from dreamference.node.node_certificate import DEFAULT_NAMES

REPO: Final[Path] = Path(__file__).resolve().parents[1]
MINUTES: Final[dict[float, str]] = {
    60.0: "one minute",
    120.0: "two minutes",
    180.0: "three minutes",
}
# What the pages said while every client could use every node.
CONTRADICTIONS: Final[tuple[tuple[str, str], ...]] = (
    ("docs/nodes/connect.md", 'none is "primary"'),
    ("docs/nodes/connect.md", "uses the least loaded one"),
    ("docs/nodes/connect.md", "Using a node (asking its model, searching) needs no pairing"),
    ("docs/nodes/remote-sessions.md", "Start a session on any of your nodes"),
    ("docs/nodes/remote-sessions.md", "The primary places every session"),
    ("docs/nodes/remote.md", "steering sessions on your nodes"),
    ("specs/README.md", "balancing not wired yet"),
    ("specs/README.md", "slices 0 and 1 in 0.9.10 switched off"),
)


def _read(path: str) -> str:
    """A page as one line, so a sentence is found wherever it wraps."""
    return " ".join((REPO / path).read_text(encoding="utf-8").split())


def test_the_page_names_the_address_the_door_has() -> None:
    page = _read("docs/nodes/one-address.md")
    assert set(re.findall(r"https://([a-z.]+)", page)) == set(DEFAULT_NAMES)


def test_the_limits_and_messages_are_the_ones_the_door_uses() -> None:
    page = _read("docs/nodes/one-address.md")
    assert f"for {MINUTES[PlacementLimits().interactive_wait_s]} at most" in page
    assert f"can have {DEFAULT_USER_SESSIONS} sessions running at a time" in page
    quoted = re.findall(r'\| "([^"]+)" \|', page)
    errors = (
        GroupEndpointError.overloaded(120.0),
        GroupEndpointError.user_sessions(DEFAULT_USER_SESSIONS, 120.0),
    )
    assert len(quoted) == len(errors)
    for text, error in zip(quoted, errors, strict=True):
        assert error.body["error"]["message"].startswith(text)


@pytest.mark.parametrize(("path", "sentence"), CONTRADICTIONS)
def test_no_page_says_that_a_client_picks_a_node(path: str, sentence: str) -> None:
    assert sentence not in _read(path)


def test_the_pages_that_send_a_reader_to_the_primary_link_the_user_page() -> None:
    for path in ("docs/nodes/overview.md", "docs/nodes/connect.md", "docs/nodes/remote.md"):
        assert "(one-address.md)" in _read(path), path
