"""The release-candidate gate audit carries no benchmark figures or private ledger keys (#1840)."""

from __future__ import annotations

import re
from pathlib import Path
from typing import Final

REPO: Final[Path] = Path(__file__).resolve().parent.parent
AUDIT: Final[Path] = REPO / "docs" / "dev" / "release-candidate-gate-audit.md"
SPEED_FIGURE: Final[re.Pattern[str]] = re.compile(
    r"\b\d+(?:\.\d+)?\s*(?:tok(?:ens?)?/s|tps)\b",
    re.IGNORECASE,
)
PRIVATE_LEDGER_KEYS: Final[tuple[str, ...]] = (
    "release-0.9.8",
    "release-0.9.8.1",
    "w48s-e2e-testpair-1124",
    "w48s-e2e-fleet-gate",
    "rel-0992",
    "rel-0992-switch-reh",
    "rel10-release-night",
    "rel101-release-night",
    "rel11-lead-62",
)
MARKDOWN_LINK: Final[re.Pattern[str]] = re.compile(r"\[[^\]]+\]\(([^)#]+)(?:#[^)]+)?\)")


def test_release_gate_audit_quotes_no_speed_target() -> None:
    """Committed audit text quotes no tokens-per-second target or speed figure."""
    text = AUDIT.read_text(encoding="utf-8")

    assert SPEED_FIGURE.findall(text) == []


def test_release_gate_audit_names_no_private_coordinator_ledger_keys() -> None:
    """Evidence and limits describes private records as private without naming unreadable keys."""
    text = AUDIT.read_text(encoding="utf-8")
    evidence = text.split("## Evidence and limits", maxsplit=1)[1]

    assert [key for key in PRIVATE_LEDGER_KEYS if key in text] == []
    assert "ledger keys are" not in evidence.lower()
    assert "private" in evidence.lower()
    for target in MARKDOWN_LINK.findall(text):
        if target.startswith(("http://", "https://")):
            continue
        assert (AUDIT.parent / target).resolve().is_file(), target
