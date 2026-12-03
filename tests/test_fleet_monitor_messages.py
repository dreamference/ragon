"""The fleet monitor's English message table: schema, first-line length, privacy (FM-01)."""

import json
import re
from pathlib import Path
from typing import Final

REPO: Final[Path] = Path(__file__).resolve().parent.parent
TABLE: Final[Path] = REPO / "ragon-rs" / "node-monitor" / "messages" / "en.json"
PLACEHOLDERS: Final[frozenset[str]] = frozenset(
    {"node", "component", "day", "reason", "count", "nodes"}
)
KINDS: Final[frozenset[str]] = frozenset(
    {"red", "still_red", "morning_first", "green", "first_contact", "phone_path"}
)
FIRST_LINE_LIMIT: Final[int] = 60
# Worst case a first line must fit: a 16-character node, the longest component
# label (8), a day count of two digits and a count of two digits.
SAMPLE: Final[dict[str, str]] = {
    "node": "n" * 16,
    "component": "c" * 8,
    "day": "99",
    "reason": "r",
    "count": "99",
    "nodes": "99",
}
DOCS_KEYS: Final[str] = json.dumps(
    [
        "fleet.red", "fleet.red.reason", "fleet.red.hint", "fleet.red.group", "fleet.red.group.one",
        "fleet.still_red", "fleet.still_red.reason", "fleet.still_red.acked",
        "fleet.still_red.amber", "fleet.still_red.silenced",
        "fleet.morning_first", "fleet.morning_first.more", "fleet.morning_first.amber",
        "fleet.morning_first.green", "fleet.green", "fleet.green.one",
        "fleet.first_contact", "fleet.phone_path", "fleet.phone_path.reason",
        "fleet.phone_path.hint",
    ]
)  # fmt: skip
FIRST_LINES: Final[tuple[str, ...]] = (
    "fleet.red",
    "fleet.still_red",
    "fleet.morning_first",
    "fleet.morning_first.more",
    "fleet.green.one",
    "fleet.morning_first.amber",
    "fleet.morning_first.green",
    "fleet.green",
    "fleet.first_contact",
    "fleet.phone_path",
    "fleet.red.group",
    "fleet.red.group.one",
)


def table() -> dict[str, str]:
    data = json.loads(TABLE.read_text(encoding="utf-8"))
    assert isinstance(data, dict)
    return data


def test_every_key_is_fleet_kind_and_every_kind_is_present() -> None:
    keys = table()
    assert {key.split(".")[1] for key in keys} == KINDS
    assert all(key.startswith("fleet.") for key in keys)
    for key, text in keys.items():
        assert isinstance(text, str) and text.strip(), key


def test_the_key_set_is_exactly_the_documented_one() -> None:
    assert set(table()) == set(json.loads(DOCS_KEYS))


def test_first_lines_carry_their_mandatory_placeholders() -> None:
    keys = table()
    for key in ("fleet.red", "fleet.still_red", "fleet.green", "fleet.green.one"):
        assert {"node", "component"} <= set(re.findall(r"\{(\w+)\}", keys[key])), key
    assert "{day}" in keys["fleet.morning_first"] and "{node}" in keys["fleet.morning_first"]
    assert "{day}" in keys["fleet.still_red"] and "{day}" in keys["fleet.green"]


def test_placeholders_are_the_allowed_set() -> None:
    for key, text in table().items():
        assert set(re.findall(r"\{([^{}]*)\}", text)) <= PLACEHOLDERS, key
        assert re.sub(r"\{[^{}]*\}", "", text).count("{") == 0, key
        assert "}" not in re.sub(r"\{[^{}]*\}", "", text), key


def test_the_first_lines_fit_sixty_characters_with_a_sixteen_character_node() -> None:
    keys = table()
    for key in FIRST_LINES:
        line = keys[key].format(**SAMPLE)
        assert len(line) <= FIRST_LINE_LIMIT, (key, len(line))
        assert "\n" not in line


def test_no_message_names_a_path_an_address_a_host_or_a_user() -> None:
    forbidden = (
        r"/", r"\\", r"~", r"@", r"https?:", r"\.(?:local|lan|com|net|org|ai)\b",
        r"\d+\.\d+\.\d+\.\d+", r"[0-9a-f]{1,4}:[0-9a-f:]{2,}", r"\bhome\b", r"\buser\b",
        r"\bhost(?:name)?\b",
    )  # fmt: skip
    for key, text in table().items():
        for pattern in forbidden:
            assert not re.search(pattern, text, re.IGNORECASE), (key, pattern)
