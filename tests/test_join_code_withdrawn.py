"""No surface offers a join code minted on the primary (withdrawn before it shipped, tracker #379).

A node joins by a push from the primary or by a request that an admin approves.
"""

from __future__ import annotations

import json
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[1]
WITHDRAWN = "node.join-code"
ROUTE = "membership:join-code"
# Where an action is declared, published, documented or shown.
SURFACES = (
    "dreamference/admin",
    "ragon-rs/web/policy.json",
    "ragon-rs/web/admin-rest.json",
    "ragon-rs/web/admin-reference.json",
    "contracts/admin-api",
    "conformance/admin-api",
    "desktop/ui/src/admin",
    "desktop/ui/i18n",
    "docs",
    "specs",
)
TEXT = frozenset({".json", ".md", ".py", ".ts", ".tsx", ".mjs"})
FIRST_RUN = "admin.first-run.firstRunText.secondaryHow"


@pytest.mark.parametrize("surface", SURFACES)
def test_no_surface_offers_the_withdrawn_join_code(surface: str) -> None:
    top = ROOT / surface
    files = [top] if top.is_file() else [p for p in top.rglob("*") if p.suffix in TEXT]
    assert files, surface
    offered = [
        str(path.relative_to(ROOT))
        for path in files
        if any(word in path.read_text(encoding="utf-8") for word in (WITHDRAWN, ROUTE))
    ]
    assert offered == []


def test_the_first_run_text_names_the_pairing_command_in_every_language() -> None:
    languages = sorted((ROOT / "desktop/ui/i18n").glob("*.json"))
    assert languages
    for path in languages:
        text = json.loads(path.read_text(encoding="utf-8"))[FIRST_RUN]
        assert "ragon-admin node add <name>" in text, path.name
