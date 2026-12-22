"""Build the Apple silicon Mac node speed tables and JSON data from row-25 benchmark JSON files.

Input: a directory of fixture JSON files (such as ``tests/fixtures/mac_speed``) or one or more JSON
file paths from that directory. Which files feed which chip is controlled by ``SHIP_COLUMN`` and
``COLUMN_SOURCES`` below: change the single ``SHIP_COLUMN`` constant to switch the shipped column.

Each file is an object with ``box``, ``chip``, ``candidate_sha``, ``splash_version``,
``splash_model``, ``draft`` and ``rows`` (each row: ``row``, ``label``, ``unit``, ``ours``,
``splash_default``, ``splash_matched``, ``mode`` greedy|sampled).

A chip's rows are merged from its files in order: the first file with a number for a row supplies
it; a row taken from a later file is marked with a dagger and its build named. Rival cells come from
the chip's ``SPLASH_SOURCES`` file when present. Output, rewritten in place between marker lines:

- the ``<!-- mac-speed:begin -->`` .. ``<!-- mac-speed:end -->`` table in ``docs/nodes/mac-speed.md``;
- ``docs/speed-mac.json``, the machine-readable benchmark data.

Usage: ``python3 scripts/mac_speed_table.py [--check] DIR_OR_FILES...``. Standard library only.
"""

from __future__ import annotations

import argparse
import json
import re
import sys
from collections.abc import Sequence
from pathlib import Path
from typing import Any, Final

ROOT: Final[Path] = Path(__file__).resolve().parent.parent
TARGETS: Final[tuple[Path, ...]] = (ROOT / "docs/nodes/mac-speed.md",)
SPEED_JSON: Final[Path] = ROOT / "docs/speed-mac.json"
BEGIN: Final[str] = "<!-- mac-speed:begin -->"
END: Final[str] = "<!-- mac-speed:end -->"
LOWER_IS_BETTER: Final[frozenset[str]] = frozenset({"s", "GiB", "GB"})
LEVEL_PCT: Final[float] = 5.0
DRAFT_MARK: Final[str] = "DRAFT"
DAGGER: Final[str] = "†"
SAMPLED_MODE: Final[str] = "sampled"
VERDICT_LOSS: Final[str] = "LOSS"

# The shipped column: "ON" or "OFF" (ON on 128 GB, OFF at the 64 GB default, which the M5 Pro files
# already reflect).
SHIP_COLUMN: Final[str] = "ON"
COLUMN_SOURCES: Final[dict[str, dict[str, tuple[str, ...]]]] = {
    "ON": {
        "M5 Max": ("m5-max-128gb.json",),
        "M5 Pro": ("m5-pro-64gb-spot.json", "m5-pro-64gb-f797.json"),
    },
    "OFF": {
        "M5 Max": ("m5-max-128gb-off-spot.json", "m5-max-128gb-off-f797.json"),
        "M5 Pro": ("m5-pro-64gb-spot.json", "m5-pro-64gb-f797.json"),
    },
}
# Map commit SHA prefix to the engine tree SHA named in the row-25 benchmark reports.
BUILD_NAMES: Final[dict[str, str]] = {"8be98636": "f797cfb5"}
SPLASH_SOURCES: Final[dict[str, tuple[str, ...]]] = {
    "M5 Max": ("m5-max-128gb.json",),
    "M5 Pro": ("m5-pro-64gb.json",),
}
SAMPLED_SLOT: Final[dict[str, str]] = {
    "row": "S8s",
    "label": "Write a short answer, sampled (server default temperature)",
    "unit": "tok/s",
    "mode": SAMPLED_MODE,
}
STRUCTURED_NOTE: Final[str] = (
    "Structured output is off by default on the Mac in 0.9.10; these numbers were measured with it "
    "on, and speed is the same with it on (measured equal within noise)."
)
TABLE_STYLE: Final[str] = (
    "<style>.mac-speed-wrap table:not([class]) :is(th,td){overflow-wrap:normal;word-break:normal}"
    ".mac-speed-wrap table:not([class]) :is(th,td):nth-child(n+2){white-space:nowrap}</style>"
)


def chip_name(raw: str) -> str:
    """Return ``M5 Max`` or ``M5 Pro`` from raw chip text such as ``Apple M5 Max, 128 GB``."""
    match = re.search(r"M\d (?:Max|Pro|Ultra)", raw)
    return match.group(0) if match else raw


def load(path: Path) -> dict[str, Any]:
    """Load one fixture JSON file as a normalized dictionary with ``chip`` and ``rows``."""
    data: Any = json.loads(path.read_text(encoding="utf-8"))
    if isinstance(data, list):
        data = {
            "box": path.stem,
            "chip": (data[0].get("chip") if data else path.stem),
            "rows": data,
        }
    result: dict[str, Any] = dict(data)
    result["chip"] = chip_name(str(result["chip"]))
    return result


def _num(value: float | int | None) -> str:
    """Format a measured metric or return ``pending`` when absent."""
    return "pending" if value is None else f"{float(value):.4g}"


def _build(sha: str) -> str:
    """Return the canonical short build identifier for ``sha``."""
    return BUILD_NAMES.get(sha[:8], sha[:8])


def _order(row: str) -> tuple[int, str]:
    """Return sort key placing S3 before S4, S5 before S5t, S8 before S8s, and S15a before S15b."""
    match = re.match(r"S(\d+)(\D*)$", row)
    return (int(match.group(1)), match.group(2)) if match else (999, row)


def pct(ours: float | int | None, rival: float | int | None, unit: str) -> float | None:
    """Return signed percentage difference where negative means Ragon is worse than the rival."""
    if not ours or not rival:
        return None
    ours_f, rival_f = float(ours), float(rival)
    if unit in LOWER_IS_BETTER:
        return (rival_f - ours_f) / rival_f * 100.0
    return (ours_f - rival_f) / rival_f * 100.0


def verdict(ours: float | int | None, rival: float | int | None, unit: str) -> str:
    """Return ``WIN``, ``LEVEL`` (within 5 %), ``LOSS``, or ``pending`` without both figures."""
    value = pct(ours, rival, unit)
    if value is None:
        return "pending"
    return "LEVEL" if abs(value) < LEVEL_PCT else ("WIN" if value > 0 else VERDICT_LOSS)


def _cell(ours: float | int | None, rival: float | int | None, unit: str) -> str:
    """Format one verdict table cell with signed rounded percentage."""
    value = pct(ours, rival, unit)
    return "n/a" if value is None else f"{verdict(ours, rival, unit)} ({value:+.0f} %)"


def _fill_splash_columns(
    rows: dict[str, dict[str, Any]], splash_files: list[dict[str, Any]]
) -> None:
    """Populate ``splash_default`` and ``splash_matched`` on ``rows`` from ``splash_files``."""
    for r in (entry for data in splash_files for entry in data["rows"]):
        mine = rows.get(str(r["row"]))
        if mine is None:
            continue
        for key in ("splash_default", "splash_matched"):
            if r.get(key) is not None:
                mine[key] = r[key]


def _ensure_sampled_slot(
    rows: dict[str, dict[str, Any]], splash_files: list[dict[str, Any]]
) -> None:
    """Insert the sampled ``S8s`` slot row when no measured sampled row is present."""
    if any(r.get("mode") == SAMPLED_MODE and r.get("ours") is not None for r in rows.values()):
        return
    rows.pop(SAMPLED_SLOT["row"], None)
    slot: dict[str, Any] = dict(
        SAMPLED_SLOT,
        ours=None,
        splash_default=None,
        splash_matched=None,
        build=None,
    )
    for data in splash_files:
        for r in data["rows"]:
            if r.get("mode") == SAMPLED_MODE and r.get("splash_default") is not None:
                slot["splash_default"] = r["splash_default"]
    rows[str(slot["row"])] = slot


def merge_chip(files: list[dict[str, Any]], splash_files: list[dict[str, Any]]) -> dict[str, Any]:
    """Merge a chip's rows from ``files`` in priority order and fill rival cells from ``splash_files``."""
    head = files[0]
    rows: dict[str, dict[str, Any]] = {}
    for data in files:
        build_id = _build(str(data.get("candidate_sha", "unknown")))
        for r in data["rows"]:
            have = rows.get(str(r["row"]))
            if have is None or (have.get("ours") is None and r.get("ours") is not None):
                row = dict(r)
                row["build"] = build_id
                row["source_box"] = data.get("box")
                rows[str(r["row"])] = row
    _fill_splash_columns(rows, splash_files)
    _ensure_sampled_slot(rows, splash_files)
    main_build = _build(str(head.get("candidate_sha", "unknown")))
    ref = splash_files[0] if splash_files else head
    return {
        "box": head.get("box"),
        "chip": head["chip"],
        "candidate_sha": main_build,
        "column": head.get("column", ""),
        "draft": any(bool(d.get("draft")) for d in files),
        "splash_version": ref.get("splash_version", "?"),
        "splash_model": ref.get("splash_model", "?"),
        "rows": sorted(rows.values(), key=lambda r: _order(str(r["row"]))),
    }


def _draft(data: dict[str, Any]) -> bool:
    """Return True when ``data`` is marked as a draft measurement."""
    return bool(data.get("draft"))


def _mode(r: dict[str, Any]) -> str:
    """Return human-readable decoding mode label for ``r``."""
    return SAMPLED_MODE if r.get("mode") == SAMPLED_MODE else "greedy (temperature 0)"


def losses(data: dict[str, Any], key: str) -> list[str]:
    """Return formatted list of greedy rows that are a ``LOSS`` against rival column ``key``."""
    out: list[str] = []
    for r in data["rows"]:
        if (
            r.get("mode") != SAMPLED_MODE
            and verdict(r.get("ours"), r.get(key), str(r["unit"])) == VERDICT_LOSS
        ):
            diff = pct(r.get("ours"), r.get(key), str(r["unit"]))
            assert diff is not None
            out.append(f"{r['row']} {r['label']} ({diff:+.0f} %)")
    return out


def chip_table(data: dict[str, Any]) -> str:
    """Render the Markdown comparison table and loss summary for one Apple silicon chip."""
    draft = _draft(data)
    daggers = sorted(
        {
            str(r["build"])
            for r in data["rows"]
            if r.get("build") and r["build"] != data["candidate_sha"]
        }
    )
    lines: list[str] = [
        f"#### {data['chip']}",
        "",
        f"Splash {data.get('splash_version', '?')}; default mode: unsloth/Qwen3.8-27B-GGUF UD-Q4_K_M, matched "
        f"mode: the Ragon checkpoint run through Splash. Ragon: build {data['candidate_sha']}. {STRUCTURED_NOTE} "
        "Median of 3 repetitions (the Splash cells are copied from the same chip's Splash run)."
        + (f" **{DRAFT_MARK}: not final numbers.**" if draft else ""),
        "",
        '<div class="mac-speed-wrap" style="overflow-x:auto" markdown="1">',
        "",
        "| Row | Mode | Unit | Ragon | Splash (default) | Splash (matched) | Against default | Against matched |",
        "| --- | --- | --- | --- | --- | --- | --- | --- |",
    ]
    for r in data["rows"]:
        mark = (
            DAGGER
            if r.get("build") and r["build"] != data["candidate_sha"] and r.get("ours") is not None
            else ""
        )
        if r.get("mode") == SAMPLED_MODE and r.get("ours") is None:
            ours = "pending"
        elif r.get("ours") is None:
            ours = "not measured"
        else:
            ours = _num(r.get("ours")) + mark
        unit = str(r["unit"])
        cells = [
            ours,
            _num(r.get("splash_default")),
            _num(r.get("splash_matched")),
            _cell(r.get("ours"), r.get("splash_default"), unit),
            _cell(r.get("ours"), r.get("splash_matched"), unit),
        ]
        if draft:
            cells = [f"{DRAFT_MARK} {c}" for c in cells]
        lines.append(
            f"| {r['row']} {r['label']} | {_mode(r)} | {unit} | " + " | ".join(cells) + " |"
        )
    lines.extend(["", "</div>"])
    if daggers:
        joined = ", ".join(daggers)
        lines.extend(
            [
                "",
                f"{DAGGER} Rows measured on build {joined} "
                "(the spot run on the build above did not repeat them).",
            ]
        )
    for key, name in (("splash_default", "default"), ("splash_matched", "matched")):
        names = losses(data, key)
        lines.extend(
            [
                "",
                f"**Losses against Splash {name}:** "
                + ("; ".join(names) if names else "none")
                + ".",
            ]
        )
    lines.append("")
    return "\n".join(lines)


def build_markdown(files: list[dict[str, Any]]) -> str:
    """Build the full ``<!-- mac-speed:begin -->`` .. ``<!-- mac-speed:end -->`` Markdown block."""
    out: list[str] = [BEGIN, "", TABLE_STYLE, ""]
    if any(_draft(d) for d in files):
        out.extend(
            [
                f"> **{DRAFT_MARK}.** Numbers below are not final.",
                "",
            ]
        )
    out.extend([chip_table(d) for d in files])
    out.append(END)
    return "\n".join(out)


def build_speed(files: list[dict[str, Any]]) -> dict[str, Any]:
    """Build the machine-readable ``docs/speed-mac.json`` payload."""
    series: list[dict[str, Any]] = []
    for d in files:
        series.append(
            {
                "id": f"mac-{re.sub(r'[^a-z0-9]+', '-', str(d['chip']).lower()).strip('-')}",
                "chip": d["chip"],
                "release": "0.9.10",
                "draft": _draft(d),
                "candidate_sha": d.get("candidate_sha"),
                "column": SHIP_COLUMN,
                "rival": f"Splash {d.get('splash_version')}",
                "method": "Median of 3 repetitions; greedy rows send temperature 0.",
                "columns": ["ragon-serve", "Splash (default)", "Splash (matched)"],
                "rows": [
                    {
                        "label": f"{r['row']} {r['label']}",
                        "unit": r["unit"],
                        "mode": r.get("mode", "greedy"),
                        "build": r.get("build"),
                        "values": [r.get("ours"), r.get("splash_default"), r.get("splash_matched")],
                        "verdicts": [
                            verdict(r.get("ours"), r.get("splash_default"), str(r["unit"])),
                            verdict(r.get("ours"), r.get("splash_matched"), str(r["unit"])),
                        ],
                    }
                    for r in d["rows"]
                ],
            }
        )
    return {"series": series}


def splice(text: str, block: str) -> str:
    """Replace the ``<!-- mac-speed:begin -->`` .. ``<!-- mac-speed:end -->`` region in ``text``."""
    pattern = re.compile(re.escape(BEGIN) + r".*?" + re.escape(END), re.DOTALL)
    if not pattern.search(text):
        raise ValueError("marker lines missing")
    return pattern.sub(lambda _m: block, text, count=1)


def collect(source: Path | Sequence[Path], column: str = SHIP_COLUMN) -> list[dict[str, Any]]:
    """Collect merged per-chip data for ``column`` from a fixture directory or JSON file list."""
    if isinstance(source, Path):
        base_dir = source if source.is_dir() else source.parent
        by_name = (
            {p.name: p for p in base_dir.glob("*.json")}
            if source.is_dir()
            else {source.name: source}
        )
    elif len(source) == 1 and source[0].is_dir():
        base_dir = source[0]
        by_name = {p.name: p for p in base_dir.glob("*.json")}
    else:
        base_dir = source[0].parent
        by_name = {p.name: p for p in source}
    chips: list[dict[str, Any]] = []
    for chip, names in COLUMN_SOURCES[column].items():
        files = [load(by_name.get(n, base_dir / n)) for n in names]
        splash = [load(by_name.get(n, base_dir / n)) for n in SPLASH_SOURCES[chip]]
        chips.append(merge_chip(files, splash))
    return chips


def main(argv: list[str] | None = None) -> int:
    """Entry point for regenerating or checking the Mac speed tables and JSON data."""
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument(
        "inputs",
        nargs="+",
        type=Path,
        help="Fixture directory or fixture JSON files",
    )
    ap.add_argument("--check", action="store_true", help="Exit 1 when an output is out of date")
    args = ap.parse_args(argv)
    files = collect(args.inputs)
    block = build_markdown(files)
    speed = json.dumps(build_speed(files), indent=2) + "\n"
    stale: list[Path] = []
    for path in TARGETS:
        old = path.read_text(encoding="utf-8")
        new = splice(old, block)
        if new != old:
            stale.append(path)
            if not args.check:
                path.write_text(new, encoding="utf-8")
    if not SPEED_JSON.exists() or SPEED_JSON.read_text(encoding="utf-8") != speed:
        stale.append(SPEED_JSON)
        if not args.check:
            SPEED_JSON.write_text(speed, encoding="utf-8")
    for path in stale:
        sys.stdout.write(
            ("stale: " if args.check else "wrote: ") + str(path.relative_to(ROOT)) + "\n"
        )
    return 1 if (args.check and stale) else 0


if __name__ == "__main__":
    sys.exit(main())
