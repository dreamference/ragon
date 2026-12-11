"""Build the Mac node speed table from the bench-gate3-mac JSON files.

Input: the directory ``scratch/reports/bench-gate3-mac`` (or a copy of it). Which files feed which chip is
decided by ``SHIP_COLUMN`` and ``COLUMN_SOURCES`` below: change the one constant to switch the shipped
column. Each file is an object with ``box``, ``chip``, ``candidate_sha``, ``splash_version``,
``splash_model``, ``draft`` and ``rows`` (each row: ``row``, ``label``, ``unit``, ``ours``,
``splash_default``, ``splash_matched``, ``mode`` greedy|sampled).

A chip's rows are merged from its files in order: the first file with a number for a row supplies it;
a row taken from a later file is marked with a dagger and its build named. Rival cells come from the chip's
``SPLASH_SOURCES`` file when it has them (same chip, same rival version). Output, rewritten
in place between marker lines:

- the table in ``docs/nodes/mac.md``, ``docs/reference/benchmarks.md`` and the Mac release notes;
- ``docs/speed-mac.json``, the page's benchmark data.

While any input says ``draft`` (or a number is missing) the table says DRAFT and the notes keep a
``{{TBD`` marker, so ``scripts/release_notes.py`` refuses them.

Usage: ``python3 scripts/mac_speed_table.py DIR [--check]``. Standard library only.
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
LOWER_IS_BETTER = {"s", "GiB", "GB"}
LEVEL_PCT = 5.0
DRAFT_MARK = "DRAFT"
DAGGER = "†"

# The shipped column: "ON" or "OFF" (decided 12-11 after the night verdicts; ON on 128 GB, OFF at the
# 64 GB default, which the M5 Pro files already are).
SHIP_COLUMN = "ON"
COLUMN_SOURCES = {
    "ON": {
        "M5 Max": ("puffin-studio-1.json",),
        "M5 Pro": ("puffin-mini-2-MEMFIX-spot.json", "puffin-mini-3.json"),
    },
    "OFF": {
        "M5 Max": ("puffin-studio-1-OFF-spot.json", "puffin-studio-1-OFF-f797.json"),
        "M5 Pro": ("puffin-mini-2-MEMFIX-spot.json", "puffin-mini-3.json"),
    },
}
# The build a file's candidate_sha is known by in the reports (mini-3's file names the commit, the report the tree).
BUILD_NAMES = {"8be98636": "f797cfb5"}
SPLASH_SOURCES = {"M5 Max": ("puffin-studio-1.json",), "M5 Pro": ("puffin-mini-2.json",)}
SAMPLED_SLOT = {
    "row": "S8s",
    "label": "Write a short answer, sampled (server default temperature)",
    "unit": "tok/s",
    "mode": "sampled",
}
STRUCTURED_NOTE = (
    "Structured output is off by default on the Mac in 0.9.10; these numbers were measured with it on, and speed "
    "is the same with it on (row 25 verdict 3c: on = off within noise)."
)
LLAMA_NOTE = {
    "M5 Max": (
        "Against llama.cpp (commit 171527522610996f, M5 Max): Ragon is faster on every speed row (reading "
        "+48 %, +70 % and +83 % at 2K, 32K and 100K, plain writing +15 %, writing with the drafter +66 %, "
        "second turn); one loss: model load, 20.6 s against 2.10 s (-90 %)."
    )
}


def chip_name(raw: str) -> str:
    """``M5 Max`` or ``M5 Pro`` from a file's chip text such as ``Apple M5 Max, 128 GB``."""
    match = re.search(r"M\d (?:Max|Pro|Ultra)", raw)
    return match.group(0) if match else raw


def load(path: Path) -> dict:
    """One box's file as an object with ``rows``; a bare list gets the chip from its rows."""
    data = json.loads(path.read_text(encoding="utf-8"))
    if isinstance(data, list):
        data = {
            "box": path.stem,
            "chip": (data[0].get("chip") if data else path.stem),
            "rows": data,
        }
    data["chip"] = chip_name(data["chip"])
    return data


def _num(value: float | None) -> str:
    return "pending" if value is None else f"{value:.4g}"


def _build(sha: str) -> str:
    return BUILD_NAMES.get(sha[:8], sha[:8])


def _order(row: str) -> tuple:
    """Sort key: S3 before S4, S5 before S5t, S15a before S15b, S8 before S8s."""
    m = re.match(r"S(\d+)(\D*)$", row)
    return (int(m.group(1)), m.group(2)) if m else (999, row)


def pct(ours: float | None, rival: float | None, unit: str) -> float | None:
    """Signed percent: negative means Ragon is worse (slower, longer or larger) than the rival."""
    if not ours or not rival:
        return None
    return (rival - ours) / rival * 100 if unit in LOWER_IS_BETTER else (ours - rival) / rival * 100


def verdict(ours: float | None, rival: float | None, unit: str) -> str:
    """WIN, LEVEL (within 5 %) or LOSS, or ``pending`` without both numbers."""
    value = pct(ours, rival, unit)
    if value is None:
        return "pending"
    return "LEVEL" if abs(value) < LEVEL_PCT else ("WIN" if value > 0 else "LOSS")


def _cell(ours: float | None, rival: float | None, unit: str) -> str:
    value = pct(ours, rival, unit)
    return "n/a" if value is None else f"{verdict(ours, rival, unit)} ({value:+.0f} %)"


def merge_chip(files: list[dict], splash_files: list[dict]) -> dict:
    """The chip's merged object: rows from ``files`` in order, rival cells filled from ``splash_files``."""
    head = files[0]
    rows: dict[str, dict] = {}
    for data in files:
        for r in data["rows"]:
            have = rows.get(r["row"])
            if have is None or (have.get("ours") is None and r.get("ours") is not None):
                row = dict(r)
                row["build"] = _build(data.get("candidate_sha", "unknown"))
                row["source_box"] = data.get("box")
                rows[r["row"]] = row
    for key in ("splash_default", "splash_matched"):
        for data in splash_files:
            for r in data["rows"]:
                mine = rows.get(r["row"])
                if mine is not None and r.get(key) is not None:
                    mine[key] = r[key]
    if not any(r.get("mode") == "sampled" and r.get("ours") is not None for r in rows.values()):
        rows.pop(SAMPLED_SLOT["row"], None)
        slot = dict(SAMPLED_SLOT, ours=None, splash_default=None, splash_matched=None, build=None)
        for data in splash_files:
            for r in data["rows"]:
                if r.get("mode") == "sampled" and r.get("splash_default") is not None:
                    slot["splash_default"] = r["splash_default"]
        rows[slot["row"]] = slot
    main_build = _build(head.get("candidate_sha", "unknown"))
    ref = splash_files[0] if splash_files else head
    return {
        "box": head.get("box"),
        "chip": head["chip"],
        "candidate_sha": main_build,
        "column": head.get("column", ""),
        "draft": any(d.get("draft") for d in files),
        "splash_version": ref.get("splash_version", "?"),
        "splash_model": ref.get("splash_model", "?"),
        "rows": sorted(rows.values(), key=lambda r: _order(r["row"])),
    }


def _draft(data: dict) -> bool:
    return bool(data.get("draft"))


def _mode(r: dict) -> str:
    return "sampled" if r.get("mode") == "sampled" else "greedy (temperature 0)"


def losses(data: dict, key: str) -> list[str]:
    """The rows that are a LOSS against the rival column ``key``, with their percent."""
    out = []
    for r in data["rows"]:
        if r.get("mode") != "sampled" and verdict(r.get("ours"), r.get(key), r["unit"]) == "LOSS":
            out.append(f"{r['row']} {r['label']} ({pct(r['ours'], r[key], r['unit']):+.0f} %)")
    return out


def chip_table(data: dict) -> str:
    """The Markdown table of one chip: ours beside Splash's default and matched modes, with the verdicts."""
    draft = _draft(data)
    daggers = sorted(
        {r["build"] for r in data["rows"] if r.get("build") and r["build"] != data["candidate_sha"]}
    )
    lines = [
        f"#### {data['chip']}",
        "",
        f"Splash {data.get('splash_version', '?')}; default mode: unsloth/Qwen3.8-27B-GGUF UD-Q4_K_M, matched "
        f"mode: our own checkpoint through Splash. Ours: build {data['candidate_sha']}, {STRUCTURED_NOTE} "
        "Median of 3 repetitions (the Splash cells are copied from the same chip's Splash run)."
        + (f" **{DRAFT_MARK}: not final numbers.**" if draft else ""),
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
        if r.get("mode") == "sampled" and r.get("ours") is None:
            ours = "SLOT: sampled row (gates row 45)"
        elif r.get("ours") is None:
            ours = "not measured"
        else:
            ours = _num(r.get("ours")) + mark
        cells = [
            ours,
            _num(r.get("splash_default")),
            _num(r.get("splash_matched")),
            _cell(r.get("ours"), r.get("splash_default"), r["unit"]),
            _cell(r.get("ours"), r.get("splash_matched"), r["unit"]),
        ]
        if draft:
            cells = [f"{DRAFT_MARK} {c}" for c in cells]
        lines.append(
            f"| {r['row']} {r['label']} | {_mode(r)} | {r['unit']} | " + " | ".join(cells) + " |"
        )
    if daggers:
        lines += [
            "",
            f"{DAGGER} Rows measured on build {', '.join(daggers)} (the spot run on the build above did not repeat them).",
        ]
    for key, name in (("splash_default", "default"), ("splash_matched", "matched")):
        names = losses(data, key)
        lines += [
            "",
            f"**Losses against Splash {name}:** " + ("; ".join(names) if names else "none") + ".",
        ]
    lines += [""]
    if data["chip"] in LLAMA_NOTE:
        lines += [LLAMA_NOTE[data["chip"]], ""]
    return "\n".join(lines)


def build_markdown(files: list[dict]) -> str:
    out = [BEGIN, ""]
    if any(_draft(d) for d in files):
        out += [
            f"> **{DRAFT_MARK}.** Numbers below are not final. {{{{TBD final re-measure}}}}",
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
                            verdict(r.get("ours"), r.get("splash_default"), r["unit"]),
                            verdict(r.get("ours"), r.get("splash_matched"), r["unit"]),
                        ],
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


def collect(directory: Path, column: str = SHIP_COLUMN) -> list[dict]:
    """The merged chips for ``column`` from the files in ``directory``."""
    chips = []
    for chip, names in COLUMN_SOURCES[column].items():
        files = [load(directory / n) for n in names]
        splash = [load(directory / n) for n in SPLASH_SOURCES[chip]]
        chips.append(merge_chip(files, splash))
    return chips


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("directory", type=Path)
    ap.add_argument("--check", action="store_true", help="exit 1 when an output is out of date")
    args = ap.parse_args(argv)
    files = collect(args.directory)
    block = build_markdown(files)
    speed = json.dumps(build_speed(files), indent=2) + "\n"
    stale = []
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
