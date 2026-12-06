"""Build the Mac node speed table from the bench-gate3-mac JSON files.

Input: one JSON file per Mac (``scratch/reports/bench-gate3-mac/<box>.json``): an object with
``box``, ``chip``, ``candidate_sha``, ``splash_version``, ``splash_model``, ``draft`` and ``rows``
(each row: ``row``, ``label``, ``unit``, ``ours``, ``splash_default``, ``mode`` greedy|sampled).
A bare list of rows is also accepted. Output, rewritten in place between marker lines:

- the table in ``docs/nodes/mac.md``, ``docs/reference/benchmarks.md`` and the release notes spec;
- ``docs/speed-mac.json``, the page's benchmark data.

While any input says ``draft`` (or a number is missing) every cell carries the word DRAFT and the
release notes carry a ``{{TBD`` marker, so ``scripts/release_notes.py`` refuses to publish them.

Usage: ``python3 scripts/mac_speed_table.py FILE... [--check]``. Standard library only.
"""

from __future__ import annotations

import argparse
import json
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
TARGETS = (
    ROOT / "docs/nodes/mac.md",
    ROOT / "docs/reference/benchmarks.md",
    ROOT / "specs/DREAMFERENCE_MAC_NOTES_0.9.10.md",
)
SPEED_JSON = ROOT / "docs/speed-mac.json"
BEGIN, END = "<!-- mac-speed:begin -->", "<!-- mac-speed:end -->"
LOWER_IS_BETTER = {"s"}
DRAFT_MARK = "DRAFT"


def load(path: Path) -> dict:
    """One box's file as an object with ``rows``; a bare list gets the chip from its rows."""
    data = json.loads(path.read_text(encoding="utf-8"))
    if isinstance(data, list):
        data = {
            "box": path.stem,
            "chip": (data[0].get("chip") if data else path.stem),
            "rows": data,
        }
    return data


def _num(value: float | None) -> str:
    if value is None:
        return "pending"
    return f"{value:.4g}"


def _change(row: dict) -> str:
    ours, rival = row.get("ours"), row.get("splash_default")
    if ours is None or rival is None or not ours or not rival:
        return "pending"
    ratio = (rival / ours) if row["unit"] in LOWER_IS_BETTER else (ours / rival)
    pct = (ratio - 1) * 100
    if abs(pct) < 5:
        return f"level ({pct:+.0f} %)"
    return f"faster by {pct:.0f} %" if pct > 0 else f"slower by {-pct:.0f} %"


def _draft(data: dict) -> bool:
    return bool(data.get("draft")) or any(
        r.get("ours") is None for r in data["rows"] if r.get("mode") != "sampled"
    )


def chip_table(data: dict) -> str:
    """The Markdown table of one chip: ours beside Splash's default mode, with the plain verdict."""
    draft = _draft(data)
    sha = data.get("candidate_sha", "unknown")
    lines = [
        f"#### {data['chip']}",
        "",
        f"Splash {data.get('splash_version', '?')}, default mode, model {data.get('splash_model', '?')}. "
        f"Ours: build {sha}. Median of 3 repetitions."
        + (
            f" **{DRAFT_MARK}: not final numbers, regenerated from the last re-measure.**"
            if draft
            else ""
        ),
        "",
        "| Row | Mode | Unit | Ragon | Splash (default) | Result |",
        "| --- | --- | --- | --- | --- | --- |",
    ]
    for r in data["rows"]:
        mode = "sampled" if r.get("mode") == "sampled" else "greedy (temperature 0)"
        cells = [_num(r.get("ours")), _num(r.get("splash_default")), _change(r)]
        if r.get("mode") == "sampled" and r.get("ours") is None:
            cells = ["SLOT: sampled row (gates row 45)", _num(r.get("splash_default")), "pending"]
        if draft:
            cells = [f"{DRAFT_MARK} {c}" for c in cells]
        lines.append(
            f"| {r['row']} {r['label']} | {mode} | {r['unit']} | " + " | ".join(cells) + " |"
        )
    slower = [r["row"] for r in data["rows"] if _change(r).startswith("slower")]
    lines += [
        "",
        (
            f"Where Ragon is slower than Splash today: {', '.join(slower)}."
            if slower
            else "Ragon is not slower than Splash by more than 5 % on any measured row."
        ),
        "",
    ]
    return "\n".join(lines)


def build_markdown(files: list[dict]) -> str:
    out = [BEGIN, ""]
    if any(_draft(d) for d in files):
        out += [
            f"> **{DRAFT_MARK}.** Numbers below are placeholders from the planning rows, not the final "
            "re-measure. {{TBD final re-measure}}",
            "",
        ]
    out += [chip_table(d) for d in files] + [END]
    return "\n".join(out)


def build_speed(files: list[dict]) -> dict:
    series = []
    for d in files:
        series.append(
            {
                "id": f"mac-{re.sub(r'[^a-z0-9]+', '-', d['chip'].lower()).strip('-')}",
                "chip": d["chip"],
                "release": "0.9.10",
                "draft": _draft(d),
                "candidate_sha": d.get("candidate_sha"),
                "rival": f"Splash {d.get('splash_version')}",
                "method": "Median of 3 repetitions; greedy rows send temperature 0.",
                "columns": ["ragon-serve", "Splash (default)"],
                "rows": [
                    {
                        "label": f"{r['row']} {r['label']}",
                        "unit": r["unit"],
                        "mode": r.get("mode", "greedy"),
                        "values": [r.get("ours"), r.get("splash_default")],
                        "comparison": _change(r),
                    }
                    for r in d["rows"]
                ],
            }
        )
    return {"series": series}


def splice(text: str, block: str) -> str:
    """``text`` with the marked region replaced by ``block`` (error when the markers are missing)."""
    pattern = re.compile(re.escape(BEGIN) + r".*?" + re.escape(END), re.S)
    if not pattern.search(text):
        raise ValueError("marker lines missing")
    return pattern.sub(lambda _m: block, text, count=1)


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("files", nargs="+", type=Path)
    ap.add_argument("--check", action="store_true", help="exit 1 when an output is out of date")
    args = ap.parse_args(argv)
    files = [load(p) for p in args.files]
    block = build_markdown(files)
    speed = json.dumps(build_speed(files), indent=2) + "\n"
    stale = []
    for path in TARGETS:
        new = splice(path.read_text(encoding="utf-8"), block)
        if new != path.read_text(encoding="utf-8"):
            stale.append(path)
            if not args.check:
                path.write_text(new, encoding="utf-8")
    if not SPEED_JSON.exists() or SPEED_JSON.read_text(encoding="utf-8") != speed:
        stale.append(SPEED_JSON)
        if not args.check:
            SPEED_JSON.write_text(speed, encoding="utf-8")
    for path in stale:
        print(("stale: " if args.check else "wrote: ") + str(path.relative_to(ROOT)))
    return 1 if (args.check and stale) else 0


if __name__ == "__main__":
    sys.exit(main())
