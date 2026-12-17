"""docs/reference/admin-rest-browser.md against the registry it describes."""

import json
import re
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
PAGE = (ROOT / "docs/reference/admin-rest-browser.md").read_text(encoding="utf-8")


def test_no_table_row_carries_text_outside_its_cells():
    """Markdown drops whatever follows a table's last column."""
    header = 0
    for line in PAGE.splitlines():
        if not line.startswith("|"):
            header = 0
            continue
        assert line.endswith("|"), line
        cells = line.count("|") - line.count("\\|")
        header = header or cells
        assert cells == header, line


def test_the_confirmation_targets_are_the_registrys():
    registry = json.loads((ROOT / "ragon-rs/web/admin-rest.json").read_text(encoding="utf-8"))
    policy = json.loads((ROOT / "ragon-rs/web/policy.json").read_text(encoding="utf-8"))
    actions = policy["adminActions"]["actions"]
    wanted = {}
    for operation in registry:
        if operation["binding"] != "catalogue" or "targetField" not in operation:
            continue
        entry = actions[operation["id"]]
        dangerous = (
            operation.get("destructive")
            or entry["risk"] == "danger"
            or any(rule.get("risk") == "danger" for rule in entry.get("when", []))
        )
        if dangerous and not entry["inputs"][operation["targetField"]].startswith("list:"):
            wanted[operation["id"]] = operation["targetField"]
    table = PAGE.split("| Operation | `target` is the input |")[1].split("\n\n")[0]
    assert dict(re.findall(r"^\| `([\w.-]+)` \| `(\w+)` \|$", table, re.MULTILINE)) == wanted
