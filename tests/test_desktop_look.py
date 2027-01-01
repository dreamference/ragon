"""scripts/qa/desktop_look.py: the comparison of the desktop app's measured look with its table."""

from __future__ import annotations

import importlib.util
import json
import re
from pathlib import Path
from typing import Any

import pytest

ROOT = Path(__file__).resolve().parents[1]
SPEC = importlib.util.spec_from_file_location(
    "desktop_look", ROOT / "scripts" / "qa" / "desktop_look.py"
)
assert SPEC is not None and SPEC.loader is not None
look = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(look)

STYLE = {
    "fontSize": "14px",
    "color": "rgb(26, 28, 31)",
    "backgroundColor": "rgba(26, 28, 31, 0.055)",
    "borderTopLeftRadius": "12.5px",
    "borderTopWidth": "1px",
    "borderTopStyle": "solid",
    "borderTopColor": "rgba(0, 0, 0, 0)",
    "transitionDuration": "0.15s, 0.15s",
    "paddingTop": "0px",
    "paddingRight": "8px",
    "paddingBottom": "0px",
    "paddingLeft": "8px",
}


def element(
    tag: str, classes: str, parent: int, box: list[float], text: str = "", **attrs: str
) -> dict[str, Any]:
    return {"t": tag, "c": classes, "x": text, "a": attrs, "p": parent, "r": box, "s": dict(STYLE)}


@pytest.fixture
def folder(tmp_path: Path) -> Path:
    els = [
        element("div", "side", -1, [0, 0, 283, 800]),
        element("button", "row first", 0, [8, 88, 263, 30], "New chat", title="New"),
        element("svg", "", 1, [16, 95, 16, 16]),
        element("button", "row", 0, [8, 120, 263, 20], "Older chat"),
        element("svg", "", 3, [16, 122, 14, 14]),
        element("div", "main", -1, [283, 0, 900, 800]),
        element("button", "row", 5, [300, 0, 50, 28], "Elsewhere"),
    ]
    (tmp_path / "light-home.json").write_text(
        json.dumps({"els": els, "vars": {"--fast": ".15s"}, "rules": ["button:active { }"]}),
        encoding="utf-8",
    )
    return tmp_path


def verdicts(folder: Path, tmp_path: Path, *lines: str) -> list[bool]:
    table = tmp_path / "table.tsv"
    table.write_text(
        "# a comment\n" + "".join("X1\t" + line.replace("|", "\t") + "\n" for line in lines),
        encoding="utf-8",
    )
    return [result["met"] for result in look.compare(folder, look.read_table(table))]


@pytest.mark.parametrize(
    ("line", "met"),
    [
        ("home|.side .row|h|31", True),  # 1 px
        ("home|.side .row|h|31.5", False),
        ("home|.side|w|271", True),  # 5 % above 40 px
        ("home|.side|w|262", False),
        ("home|.row|fontSize|13px", False),  # exact
        ("home|.row|color|rgb(29, 28, 31)", True),  # 3 per channel
        ("home|.row|color|rgb(30, 28, 31)", False),
        ("home|.row|backgroundColor|rgb(242, 243, 243)", True),  # laid over the page
        ("home|.row|transitionDuration|0.17s", True),  # 20 ms
        ("home|.row|transitionDuration|0.18s", False),
        ("home|.row|line|none", True),  # a border nobody sees
        ("home|.row|pad|0px 8px 0px 8px", True),
        ("home|.row|pad|0px 8px 0px 10px", False),
        ("home|.side .row|count|2", True),
        ("home|.row|count|3", True),
        ("home|.row @2|y|120", True),
        ("home|.row @2 svg|w|14", True),
        ("home|.row @2|borderTopLeftRadius|10px", True),  # round ends on a 20 px box
        ("home|.row|borderTopLeftRadius|10px", False),
        ("home|[title=New]|text|~chat", True),
        ("home|[title=New]|text|!chat", False),
        ("home|button:text(Older)|h|<=20", True),
        ("home|button:text(Older)|h|>=22", False),
        ("home|*|var:--fast|0.15s", True),
        ("home|*|rule|~button:active", True),
        ("home|.nowhere|h|30", False),
        ("home|.nowhere|count|0", True),
        ("elsewhere|.row|h|30", False),  # the surface was not measured
        ("dark-home|.row|h|30", False),
        ("home|.row|color|rgb(90, 90, 90)|rgb(26, 28, 31); contrast", True),
        ("home|.row|color|rgb(90, 90, 90)|rgb(60, 60, 60); contrast", False),
    ],
)
def test_a_value_is_met_within_the_tolerance(
    folder: Path, tmp_path: Path, line: str, met: bool
) -> None:
    assert verdicts(folder, tmp_path, line) == [met]


def test_dark_colours_lie_over_the_dark_page() -> None:
    assert look.colour("rgba(255, 255, 255, 0.1)", "dark") == pytest.approx((47.1, 47.1, 47.1))


def test_the_command_names_what_is_missed(
    folder: Path, tmp_path: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    table = tmp_path / "table.tsv"
    table.write_text("A1\thome\t.side .row\th\t30\nB2\thome\t.side .row\th\t40\n", encoding="utf-8")
    assert look.main([str(folder), "--table", str(table), "--rows", "A"]) == 0
    capsys.readouterr()
    assert look.main([str(folder), "--table", str(table), "--missed", "--markdown"]) == 1
    printed = capsys.readouterr()
    assert "| B2 | light-home | .side .row | h | 40 | 30 | MISSED |" in printed.out
    assert "A1" not in printed.out
    assert "1 of 2 values met" in printed.err


def test_every_line_of_the_table_is_readable_and_names_a_measured_surface() -> None:
    spec = (ROOT / "desktop" / "electron" / "e2e" / "measure-look.e2e.ts").read_text(
        encoding="utf-8"
    )
    states = spec[spec.index("const STATES") : spec.index("/** Every visible element")]
    names = set(re.findall(r'^  "?([a-z0-9-]+)"?: ', states, re.M))
    lines = look.read_table()
    assert len(lines) > 400
    for rows, surface, control, what, wanted, kept in lines:
        assert all(re.fullmatch(r"[VNLIB]\d{3}", row) for row in rows), rows
        assert surface.split("-", 1)[1] in names, surface
        assert control and what and wanted
        assert not kept or "; " in kept


def test_settled_keep_rows_and_five_look_rows_match_table(tmp_path: Path) -> None:
    """Owner ruling of 2026-12-26 (#2217): five rows follow the reference, three keep Ragon's own."""
    table = look.read_table()
    settled = {
        ("V102", "light-account-menu", "text", "Ctrl+,", ""),
        ("V102", "light-account-menu", "text", "Ctrl+/", ""),
        ("L010", "light-more-menu", "count", "2", ""),
        ("L010", "light-more-menu", "opacity", "0", ""),
        ("V076", "light-work-thread-done", "count", "0", ""),
        ("V076", "light-work-thread-done", "count", "2", ""),
        ("V074", "light-work-thread-done", "count", "1", ""),
        ("V009", "light-ask-home", "count", "1", ""),
        ("V034", "light-ask-home", "count", "1", "0; Ask edits nothing"),
        (
            "V153",
            "light-settings-personalization",
            "count",
            "1",
            "0; Ragon keeps one instructions set",
        ),
        (
            "V115",
            "light-settings-general",
            "count",
            ">=1",
            "0; none of the rows opens an outside web page",
        ),
    }
    assert settled <= {(row, line[1], *line[3:]) for line in table for row in line[0]}
    rows = {row for row, *_ in settled}
    lines = [
        line for line in table if rows & set(line[0]) and line[3] in ("count", "text", "opacity")
    ]
    assert len(lines) == 12

    def unmet(**surfaces: list[dict[str, Any]]) -> list[str]:
        for name, els in surfaces.items():
            file = tmp_path / f"light-{name.replace('_', '-')}.json"
            file.write_text(json.dumps({"els": els, "vars": {}, "rules": []}), encoding="utf-8")
        return [
            f"{result['rows'][0]} {result['control']}"
            for result in look.compare(tmp_path, lines)
            if not result["met"]
        ]

    box = [0.0, 0.0, 16.0, 16.0]
    rail = element("nav", "rail", -1, box)
    line = element("span", "rail-line", 0, box)
    review = element("button", "rail-button", 0, box, **{"aria-label": "Code review"})
    menu = element("div", "rail-menu", -1, box)
    pin = element("button", "icon pin-space", 0, box)
    hidden = {**pin, "s": {**pin["s"], "opacity": "0"}}
    ends = [
        element("span", "row-end", 0, box),
        element("svg", "icon-svg icon-chevronRight", 1, box),
        element("span", "row-end", 0, box),
        element("svg", "icon-svg icon-chevronRight", 3, box),
    ]
    keys = [
        element("div", "avatar-menu", -1, box),
        element("span", "menu-key", 0, box, "Ctrl+,"),
        element("span", "menu-key", 0, box, "Ctrl+/"),
    ]
    card = [
        element("div", "turns", -1, box),
        element("div", "subagents", 0, box),
        element("div", "subagent", 1, box),
        element("span", "agent-mark working", 2, box),
        element("div", "subagent", 1, box),
        element("span", "agent-mark", 4, box),
    ]
    page = [element("main", "settings-page", -1, box)]
    now = {
        "account_menu": keys,
        "more_menu": [menu, *ends, hidden],
        "work_thread_done": card,
        "ask_home": [rail, line, review],
        "settings_personalization": page,
        "settings_general": page,
    }
    assert unmet(**now) == []
    # The look before the ruling: each of the five rows is missed.
    before = unmet(
        account_menu=keys[:2],
        more_menu=[menu, {**pin, "s": {**pin["s"], "opacity": "0.55"}}],
        work_thread_done=[
            element("footer", "composer", -1, box),
            *card[1:],
            element("span", "subagent-state", 2, box),
        ],
        ask_home=[rail],
    )
    assert {miss.split()[0] for miss in before} == {"V102", "L010", "V076", "V074", "V009"}
    assert len(before) == 7
