"""The release table of the fit check, its checker and each failure mode.

specs/DREAMFERENCE_FIT_CARD.md §4, §5.1, §8: the checker runs on the committed table, and every failure
mode on a temporary copy. Reads files only; no machine, no network.
"""

import importlib.util
import json
import re
import shutil
from collections.abc import Callable
from pathlib import Path
from typing import Any

import pytest

REPO_ROOT = Path(__file__).resolve().parent.parent
_SPEC = importlib.util.spec_from_file_location("fit_table", REPO_ROOT / "scripts" / "fit_table.py")
assert _SPEC is not None and _SPEC.loader is not None
fit_table = importlib.util.module_from_spec(_SPEC)
_SPEC.loader.exec_module(fit_table)


@pytest.fixture
def copy_root(tmp_path: Path) -> Path:
    """A temporary copy of the committed `release/` folder."""
    shutil.copytree(REPO_ROOT / "release", tmp_path / "release")
    return tmp_path


def _edit(root: Path, change: Any) -> list[str]:
    """Applies `change(table)` to the copy's table and returns the checker's errors."""
    path = root / "release" / "fit-table.json"
    table = json.loads(path.read_text(encoding="utf-8"))
    change(table)
    path.write_text(json.dumps(table), encoding="utf-8")
    return fit_table.check_table(root)


def _row(table: dict[str, Any], family: str, memory_gb: int, os: str) -> dict[str, Any]:
    return next(
        r
        for r in table["rows"]
        if (r["family"], r["memory_gb"], r["os"]) == (family, memory_gb, os)
    )


def test_the_committed_table_passes() -> None:
    assert fit_table.check_table(REPO_ROOT) == []
    assert fit_table.main(["check"]) == 0


def test_a_missing_measurement_file_is_caught(copy_root: Path) -> None:
    (copy_root / "release" / "fit-measurements" / "2026-11-30-apple-m5-max-128.md").unlink()
    errors = fit_table.check_table(copy_root)
    assert any("read_tps" in e and "not a file" in e for e in errors)


def test_an_estimate_without_a_measured_base_is_caught(copy_root: Path) -> None:
    def change(table: dict[str, Any]) -> None:
        del _row(table, "apple-m5", 128, "macos")["conversations"]["base"]

    assert any("no measured base" in e for e in _edit(copy_root, change))


def test_an_estimate_with_an_unknown_rule_is_caught(copy_root: Path) -> None:
    def change(table: dict[str, Any]) -> None:
        _row(table, "apple-m5", 64, "macos")["conversations"]["from"] = "guess"

    assert any("rule 'guess'" in e for e in _edit(copy_root, change))


def test_a_planted_host_name_is_caught(copy_root: Path) -> None:
    note = copy_root / "release" / "fit-measurements" / "2026-11-30-nvidia-gb10-conversations.md"
    note.write_text(
        note.read_text(encoding="utf-8") + "\nMeasured on " + "puff" + "in-box.\n", encoding="utf-8"
    )
    assert any("host-like token" in e for e in fit_table.check_table(copy_root))


@pytest.mark.parametrize(
    "token",
    [
        "10.1.2.3",
        "/ho" + "me/someone/x",
        "someone@example.com",
        "second-" + "puffin",
        "mini" + "-2",
    ],
)
def test_addresses_paths_and_hosts_are_caught(copy_root: Path, token: str) -> None:
    note = copy_root / "release" / "fit-measurements" / "2026-11-30-apple-m2-ultra.md"
    note.write_text(note.read_text(encoding="utf-8") + f"\nSee {token}.\n", encoding="utf-8")
    assert any("host-like token" in e for e in fit_table.check_table(copy_root))


def test_tiers_that_disagree_with_the_spec_are_caught(copy_root: Path) -> None:
    def change(table: dict[str, Any]) -> None:
        table["rules"]["tiers"][1]["min_gb"] = 48

    assert any("rules.tiers" in e for e in _edit(copy_root, change))


def test_a_row_whose_tier_disagrees_with_its_memory_is_caught(copy_root: Path) -> None:
    def change(table: dict[str, Any]) -> None:
        _row(table, "apple-m5", 64, "macos")["tier"] = "full"

    assert any("disagrees with the rule" in e for e in _edit(copy_root, change))


def test_a_48_gb_mac_row_is_an_entry_node_and_nothing_else(copy_root: Path) -> None:
    """The size a Mac family takes with the little-room warning is a node (spec §3.1)."""

    def add(tier: str) -> Callable[[dict[str, Any]], None]:
        row = {"family": "apple-m5", "memory_gb": 48, "os": "macos", "tier": tier}
        return lambda table: table["rows"].append(row)

    assert _edit(copy_root, add("entry")) == []
    assert any("disagrees with the rule ('entry')" in e for e in _edit(copy_root, add("client")))


def test_an_unknown_cell_is_absent_not_empty(copy_root: Path) -> None:
    def change(table: dict[str, Any]) -> None:
        _row(table, "nvidia-gb10", 128, "linux")["first_token_2k_s"] = {"value": None, "kind": "M"}

    assert any("value must be a number" in e for e in _edit(copy_root, change))


def test_a_client_row_carries_no_speed(copy_root: Path) -> None:
    def change(table: dict[str, Any]) -> None:
        fam = next(f for f in table["families"] if f["id"] == "apple-silicon")
        fam.update({"engine": False, "reason": "chip_generation"})
        fam.pop("min_os"), fam.pop("speed"), fam.pop("min_memory_gb")
        row = _row(table, "apple-silicon", 128, "macos")
        row["tier"] = "client"
        row["read_tps"] = {
            "value": 258,
            "kind": "M",
            "source": "release/fit-measurements/2026-11-30-apple-m2-ultra.md",
        }

    assert any("client row" in e for e in _edit(copy_root, change))


def test_build_fills_release_and_disk(copy_root: Path) -> None:
    table = fit_table.build_table(copy_root, "9.9.9")
    assert table["release"] == "9.9.9"
    assert table["rules"]["disk_needed_gb"] == fit_table.disk_needed_gb() > fit_table.HEADROOM_GB
    assert fit_table.check_table(copy_root) == []


def test_build_refuses_a_bad_release(copy_root: Path) -> None:
    with pytest.raises(SystemExit):
        fit_table.build_table(copy_root, "latest")


def test_a_hosted_asset_without_a_size_stops_the_build(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(fit_table, "HOSTED_ASSET_BYTES", {})
    with pytest.raises(SystemExit):
        fit_table.disk_needed_gb()


def test_the_tier_rule() -> None:
    tiers = fit_table.TIERS
    assert [fit_table.tier_for(gb, tiers) for gb in (256, 128, 96, 64, 48, 32)] == [
        "full",
        "full",
        "entry",
        "entry",
        "client",
        "client",
    ]


def test_an_estimate_base_must_be_a_measured_source_in_the_table(copy_root: Path) -> None:
    def change(table: dict[str, Any]) -> None:
        _row(table, "apple-m5", 128, "macos")["conversations"]["base"] = (
            "release/fit-measurements/2026-11-30-apple-m2-ultra.md"
        )

    assert any(
        "not the source of a measured cell of the same family" in e
        for e in _edit(copy_root, change)
    )


def test_an_unknown_key_and_a_duplicate_row_are_caught(copy_root: Path) -> None:
    def change(table: dict[str, Any]) -> None:
        row = _row(table, "nvidia-gb10", 128, "linux")
        row["first_token_2k"] = {"value": 1, "kind": "M", "source": row["read_tps"]["source"]}
        table["rows"].append(dict(row))

    errors = _edit(copy_root, change)
    assert any("unknown key" in e for e in errors)
    assert any("duplicate row" in e for e in errors)


def test_a_table_that_is_not_an_object_is_an_error_not_a_crash(copy_root: Path) -> None:
    (copy_root / "release" / "fit-table.json").write_text("[]", encoding="utf-8")
    assert fit_table.check_table(copy_root)


def test_the_committed_disk_figure_is_what_build_computes() -> None:
    assert fit_table.load_table(REPO_ROOT)["rules"]["disk_needed_gb"] == fit_table.disk_needed_gb()


def test_a_base_from_another_family_is_caught(copy_root: Path) -> None:
    def change(table: dict[str, Any]) -> None:
        _row(table, "apple-m5", 128, "macos")["conversations"]["base"] = _row(
            table, "nvidia-gb10", 128, "linux"
        )["read_tps"]["source"]

    assert any("same family" in e for e in _edit(copy_root, change))


def test_a_missing_row_source_and_an_unhashable_family_are_caught(copy_root: Path) -> None:
    def change(table: dict[str, Any]) -> None:
        _row(table, "apple-silicon", 128, "macos")["source"] = "release/fit-measurements/none.md"
        table["rows"].append({"family": ["x"], "memory_gb": 64, "os": "any", "tier": "entry"})

    errors = _edit(copy_root, change)
    assert any("source" in e and "none.md" in e for e in errors)
    assert any("unknown family" in e for e in errors)


def test_the_speed_floors_of_the_node_health_are_half_of_the_measured_rows() -> None:
    """specs/DREAMFERENCE_NODE_HEALTH.md N8: a release that measures a machine anew moves its floor."""
    source = (REPO_ROOT / "ragon-rs/node-monitor/src/health_rules.rs").read_text(encoding="utf-8")
    listed = source.split("FLOORS: &[(&str, f64)] = &[")[1].split("];")[0]
    floors = {kind: float(floor) for kind, floor in re.findall(r'\("([^"]+)", ([\d.]+)\)', listed)}
    table = json.loads((REPO_ROOT / "release/fit-table.json").read_text(encoding="utf-8"))
    speeds: dict[str, list[float]] = {}
    for row in table["rows"]:
        speed = row.get("write_tps")
        if speed and speed["kind"] == "M":
            kind = [kind for kind in floors if kind in speed["source"]]
            assert len(kind) == 1, f"no floor for {speed['source']}"
            speeds.setdefault(kind[0], []).append(speed["value"])
    assert floors == {kind: min(values) / 2 for kind, values in speeds.items()}


def test_the_mac_conversation_counts_are_what_the_node_starts_with():
    """The front page's fit table and the companies page state one figure (#3706)."""
    from dreamference.hardware.metal_recipes import METAL_PLANNED_CONVERSATIONS

    root = Path(__file__).resolve().parents[1]
    table = json.loads((root / "release" / "fit-table.json").read_text(encoding="utf-8"))
    stated = {
        row["memory_gb"]: row["conversations"]["value"]
        for row in table["rows"]
        if row["os"] == "macos" and "conversations" in row
    }
    assert stated == METAL_PLANNED_CONVERSATIONS
    words = {2: "two", 4: "four"}
    companies = json.loads(
        (root / "website" / "i18n" / "next" / "companies" / "en.json").read_text(encoding="utf-8")
    )
    for memory_gb, key in ((64, "companies.page_m5pro"), (128, "companies.page_m5max")):
        said = f"{words[METAL_PLANNED_CONVERSATIONS[memory_gb]]} conversations at once"
        assert said in companies[key].lower()
    pages = [root / "website" / "index.html", *sorted(root.glob("website/*/index.html"))]
    pages = [page for page in pages if '<table class="fit-table"' in page.read_text("utf-8")]
    assert len(pages) > len(("root", "en"))
    for page in pages:
        front = page.read_text(encoding="utf-8")
        assert _front_page_mac_counts(front) == METAL_PLANNED_CONVERSATIONS, page


def _front_page_mac_counts(front: str) -> dict[int, int]:
    """Memory size to conversation count, of the Mac rows of a front page's fit table."""
    counts = {}
    body = front.split('<table class="fit-table"', 1)[1].split("</table>", 1)[0]
    for chip_row in body.split("<tr>"):
        memory = re.search(r'<span class="fit-meta">(\d+)[^<]*macOS', chip_row)
        cells = chip_row.split("<td")[1:]
        # The cells after the chip's: tier, reading, writing, conversations, source date.
        value = re.search(r'<span class="fit-val">(\d+)</span>', cells[3]) if memory else None
        if value:
            counts[int(memory[1])] = int(value[1])
    return counts


def test_the_table_inside_fit_sh_states_the_mac_conversation_counts():
    """fit.sh answers from its own copy of the table when it cannot fetch one (#3706)."""
    from dreamference.hardware.metal_recipes import METAL_PLANNED_CONVERSATIONS

    root = Path(__file__).resolve().parents[1]
    script = (root / "scripts" / "fit" / "fit.sh").read_text(encoding="utf-8")
    block = script.split("# --- fit-table begin ---", 1)[1].split("# --- fit-table end ---", 1)[0]
    table = json.loads(block[block.index("{") : block.rindex("}") + 1])
    stated = {
        row["memory_gb"]: row["conversations"]["value"]
        for row in table["rows"]
        if row["os"] == "macos" and "conversations" in row
    }
    assert stated == METAL_PLANNED_CONVERSATIONS
