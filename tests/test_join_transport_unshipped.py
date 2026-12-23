"""Row A11: `JoinTransport` has no shipped implementation, and the suite says so.

`JoinCode.join` runs a five-step flow against a transport. The only implementations used to be
fakes written inside tests, which proved nothing about a real join. Until a real transport exists,
this test pins the honest state; the day one is added it goes red and must be replaced by a test
that joins two node homes through that transport (real redeem, pair, sync, check).
"""

from __future__ import annotations

import ast
from pathlib import Path

PACKAGE = Path(__file__).resolve().parents[1] / "dreamference"


def _implementers() -> list[str]:
    found: list[str] = []
    for path in sorted(PACKAGE.rglob("*.py")):
        if path.name == "join_transport.py":
            continue
        tree = ast.parse(path.read_text(encoding="utf-8"))
        for node in ast.walk(tree):
            if not isinstance(node, ast.ClassDef):
                continue
            bases = (
                base.attr if isinstance(base, ast.Attribute) else getattr(base, "id", "")
                for base in node.bases
            )
            if "JoinTransport" in bases:
                found.append(f"{path.relative_to(PACKAGE)}:{node.name}")
    return found


def test_no_production_class_implements_join_transport() -> None:
    assert _implementers() == [], (
        "a JoinTransport implementation shipped: replace this guard with a real two-home join test"
    )


def test_join_code_is_still_secret_output_while_no_transport_ships() -> None:
    from dreamference.admin.runner import SECRET_OUTPUT

    assert "node.join-code" in SECRET_OUTPUT
