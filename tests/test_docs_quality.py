"""The docs quality check judges a probe: a good page passes, broken pages name their rule."""

from __future__ import annotations

import importlib.util
from pathlib import Path

_SPEC = importlib.util.spec_from_file_location(
    "docs_quality", Path(__file__).resolve().parents[1] / "scripts" / "docs_quality.py"
)
assert _SPEC is not None and _SPEC.loader is not None
DQ = importlib.util.module_from_spec(_SPEC)
_SPEC.loader.exec_module(DQ)

BOX = {"x": 0, "y": 0, "w": 260, "h": 800, "r": 260}
ARTICLE = {"x": 300, "y": 0, "w": 800, "h": 800, "r": 1100}


def good(**over):
    probe = {
        "sheets": [40],
        "bodyBg": "rgb(10, 10, 10)",
        "tokenBg": "rgb(10, 10, 10)",
        "scheme": "slate",
        "scrollW": 1440,
        "clientW": 1440,
        "sidebar": BOX,
        "toc": {**BOX, "x": 1150, "r": 1410},
        "navToggle": False,
        "tabs": True,
        "article": ARTICLE,
        "h1": 40,
        "bodySize": 16,
        "codes": [
            {
                "font": "ui-monospace, monospace",
                "bg": "rgb(20, 20, 20)",
                "pageBg": "rgb(10, 10, 10)",
                "pad": 30,
                "border": "1px",
                "fits": True,
            }
        ],
        "tables": [{"pad": 10, "border": "1px", "fits": True}],
        "hasSearch": True,
        "vw": 1440,
    }
    probe.update(over)
    return probe


def test_good_page_passes() -> None:
    assert DQ.judge("guide", good(), 1440, "dark") == []


def test_broken_pages_name_their_rule() -> None:
    assert any("sideways" in m for m in DQ.judge("guide", good(scrollW=1800), 1440, "dark"))
    assert any("no search box" in m for m in DQ.judge("guide", good(hasSearch=False), 1440, "dark"))
    assert any("not applied" in m for m in DQ.judge("guide", good(), 1440, "light"))
    assert any("guide rail" in m for m in DQ.judge("guide", good(sidebar=None), 1440, "dark"))
    assert any(
        "monospace" in m
        for m in DQ.judge(
            "guide", good(codes=[{**good()["codes"][0], "font": "Arial"}]), 1440, "dark"
        )
    )
