"""The numbers `ragon server memory` decides with (tracker #4440) are the Advisor planner's own.

The Windows node has no Python, so ragon-rs/supervisor/src/memory_setup.rs reads them from
ragon-rs/vectors/advisor/windows-node-memory.json. Here that file is held to the planner and to
the answers the engine itself writes (tests/fixtures/advisor/windows_pair_memory.json).
"""

import json
import re
from pathlib import Path

from dreamference.advisor.windows_pair_box import (
    CARVE_OUT_MIB,
    DEDICATED_MIB,
    HOST_RESERVE_MIB,
    PAGE_FILE_SPARE_MIB,
)
from dreamference.advisor.windows_pair_plan import WindowsPairPlan

ROOT = Path(__file__).resolve().parent.parent
RULE = json.loads(
    (ROOT / "ragon-rs/vectors/advisor/windows-node-memory.json").read_text(encoding="utf-8")
)
ENGINE = json.loads(
    (ROOT / "tests/fixtures/advisor/windows_pair_memory.json").read_text(encoding="utf-8")
)


def test_the_numbers_are_the_planners() -> None:
    assert RULE["planned_mib"] == [-(-half.peak // (1 << 20)) for half in WindowsPairPlan.pair()]
    assert RULE["graphics_mib"] == DEDICATED_MIB
    assert RULE["graphics_floor_mib"] == CARVE_OUT_MIB
    assert RULE["reserve_mib"] == HOST_RESERVE_MIB
    assert RULE["spare_mib"] == PAGE_FILE_SPARE_MIB


def test_the_sizes_are_the_ones_the_engine_names() -> None:
    """The Rust side's own test asks its rule for each of these and must get the same size."""
    named = set()
    for case in ENGINE["cases"]:
        size = re.search(r"then enter (\d+) MB", case["refusal"])
        if size and not case["rows_mib"]:
            left = case["commit_mib"] - case["page_file_mib"]
            named.add((case["stage"], left, int(size[1])))
    keys = ("stage", "left_without_page_file_mib", "page_file_mib")
    assert named and named == {tuple(row[key] for key in keys) for row in RULE["page_file_sizes"]}
