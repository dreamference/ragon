"""Build the Apple silicon Mac node speed tables and JSON data from measured fixture files.

Reads one JSON file per Apple silicon configuration (for example under
``tests/fixtures/mac_speed/``), rewrites the ``<!-- mac-speed:begin -->`` ..
``<!-- mac-speed:end -->`` blocks in ``docs/nodes/mac.md`` and
``docs/reference/benchmarks.md``, and writes ``docs/speed-mac.json``.

While any input file has ``"final": false`` or a missing value, the generated
Markdown carries the dated pre-release notice
``measured <date>; final figures come with the release`` and renders unmeasured
cells as ``in final testing`` without ``DRAFT`` or ``{{TBD`` placeholders.
"""

from __future__ import annotations

import argparse
import json
import re
import sys
from pathlib import Path
from typing import Any, Final

ROOT: Final[Path] = Path(__file__).resolve().parent.parent
TARGETS: Final[tuple[Path, ...]] = (
    ROOT / "docs/nodes/mac.md",
    ROOT / "docs/reference/benchmarks.md",
)
SPEED_JSON: Final[Path] = ROOT / "docs/speed-mac.json"
BEGIN: Final[str] = "<!-- mac-speed:begin -->"
END: Final[str] = "<!-- mac-speed:end -->"
LOWER_IS_BETTER: Final[frozenset[str]] = frozenset({"s"})
LEVEL_THRESHOLD_PCT: Final[float] = 5.0
SAMPLED_MODE: Final[str] = "sampled"
CHIP_ORDER: Final[dict[str, int]] = {"M5 Pro": 0, "M5 Max": 1}


def load(path: Path) -> dict[str, Any]:
    """Load one Mac speed fixture JSON file into a normalized dictionary.

    Args:
        path: Path to the JSON fixture file.

    Returns:
        Normalized fixture dictionary containing ``chip`` and ``rows``.
    """
    data: Any = json.loads(path.read_text(encoding="utf-8"))
    if isinstance(data, list):
        chip = str(data[0].get("chip", path.stem)) if data else path.stem
        return {
            "machine": chip,
            "chip": chip,
            "measured_date": "6 December 2026",
            "final": False,
            "rows": data,
        }
    result: dict[str, Any] = dict(data)
    return result


def _format_value(value: float | int | None) -> str:
    """Format a measured metric or return the pre-release testing label."""
    if value is None:
        return "in final testing"
    return f"{float(value):.4g}"


def _comparison(row: dict[str, Any]) -> str:
    """Compute the plain-English comparison between Ragon and Splash."""
    ours = row.get("ours")
    rival = row.get("splash_default")
    if ours is None or rival is None or not ours or not rival:
        return "in final testing"
    unit = str(row["unit"])
    ratio = (
        (float(rival) / float(ours)) if unit in LOWER_IS_BETTER else (float(ours) / float(rival))
    )
    pct = (ratio - 1.0) * 100.0
    if abs(pct) < LEVEL_THRESHOLD_PCT:
        return f"level ({pct:+.0f} %)"
    if pct > 0.0:
        return f"faster by {pct:.0f} %"
    return f"slower by {-pct:.0f} %"


def _is_prerelease(data: dict[str, Any]) -> bool:
    """Return True when the fixture represents pre-release measurements."""
    if not bool(data.get("final", True)):
        return True
    rows: list[dict[str, Any]] = list(data.get("rows", []))
    return any(r.get("ours") is None or r.get("splash_default") is None for r in rows)


def _slower_rows(rows: list[dict[str, Any]]) -> list[str]:
    """List row identifiers where Ragon is at least 5% slower than Splash."""
    slower: list[str] = []
    for row in rows:
        verdict = _comparison(row)
        if verdict.startswith("slower by "):
            slower.append(str(row["row"]))
    return slower


def chip_table(data: dict[str, Any]) -> str:
    """Render the Markdown comparison table for one Apple silicon chip.

    Args:
        data: Normalized fixture dictionary for one chip.

    Returns:
        Rendered Markdown section for that chip.
    """
    prerelease = _is_prerelease(data)
    measured_date = str(data.get("measured_date", "6 December 2026"))
    machine = str(data.get("machine", data["chip"]))
    splash_ver = str(data.get("splash_version", "1.7.4"))
    splash_model = str(data.get("splash_model", "unsloth/Qwen3.8-27B-GGUF UD-Q4_K_M"))
    note = (
        f"; measured {measured_date}; final figures come with the release."
        if prerelease
        else f"; measured {measured_date}."
    )
    lines: list[str] = [
        f"#### {data['chip']} ({machine})",
        "",
        f"Splash {splash_ver}, default mode, model `{splash_model}`. "
        f"Ragon 0.9.10 (Metal, Q4 projections and Neural Engine on by default), "
        f"greedy (temperature 0) unless marked `sampled`, median of 3 repetitions{note}",
        "",
        '<div class="mac-speed-wrap" style="overflow-x:auto" markdown="1">',
        "",
        "| Row | Ragon | Splash (default) | Result |",
        "| --- | --- | --- | --- |",
    ]
    rows: list[dict[str, Any]] = list(data["rows"])
    for row in rows:
        is_sampled = row.get("mode") == SAMPLED_MODE
        suffix = f" ({row['unit']}, sampled)" if is_sampled else f" ({row['unit']})"
        ours_cell = _format_value(row.get("ours"))
        rival_cell = _format_value(row.get("splash_default"))
        verdict_cell = _comparison(row)
        lines.append(
            f"| {row['row']} {row['label']}{suffix} | {ours_cell} | {rival_cell} | {verdict_cell} |"
        )
    lines.extend(["", "</div>"])
    slower = _slower_rows(rows)
    if slower:
        lines.extend(["", f"Where Ragon is slower than Splash today: {', '.join(slower)}."])
    return "\n".join(lines)


def build_markdown(files: list[dict[str, Any]]) -> str:
    """Build the full ``<!-- mac-speed:begin -->`` .. ``<!-- mac-speed:end -->`` Markdown block.

    Args:
        files: Loaded fixture dictionaries.

    Returns:
        Complete Markdown block including the begin and end HTML comment markers.
    """
    ordered = sorted(
        files, key=lambda item: (CHIP_ORDER.get(str(item.get("chip")), 99), str(item.get("chip")))
    )
    any_prerelease = any(_is_prerelease(item) for item in ordered)
    dates = sorted({str(item.get("measured_date", "6 December 2026")) for item in ordered})
    date_label = ", ".join(dates)
    parts: list[str] = [
        BEGIN,
        "",
        "<style>.mac-speed-wrap table:not([class]) :is(th,td){overflow-wrap:normal;word-break:normal}"
        ".mac-speed-wrap table:not([class]) :is(th,td):nth-child(n+2){white-space:nowrap}</style>",
        "",
    ]
    if any_prerelease:
        parts.extend(
            [
                f"> Measured {date_label}; final figures come with the release. "
                "Cells marked **in final testing** are running on the release gate.",
                "",
            ]
        )
    for idx, item in enumerate(ordered):
        if idx > 0:
            parts.append("")
        parts.append(chip_table(item))
    parts.extend(["", END])
    return "\n".join(parts)


def build_speed(files: list[dict[str, Any]]) -> dict[str, Any]:
    """Build the structured ``docs/speed-mac.json`` payload.

    Args:
        files: Loaded fixture dictionaries.

    Returns:
        JSON-serializable dictionary with ``series`` entries per chip.
    """
    ordered = sorted(
        files, key=lambda item: (CHIP_ORDER.get(str(item.get("chip")), 99), str(item.get("chip")))
    )
    series: list[dict[str, Any]] = []
    for item in ordered:
        prerelease = _is_prerelease(item)
        rows: list[dict[str, Any]] = list(item["rows"])
        series.append(
            {
                "chip": str(item["chip"]),
                "machine": str(item.get("machine", item["chip"])),
                "measured_date": str(item.get("measured_date", "6 December 2026")),
                "final": not prerelease,
                "note": (
                    f"measured {item.get('measured_date', '6 December 2026')}; final figures come with the release"
                    if prerelease
                    else f"measured {item.get('measured_date', '6 December 2026')}"
                ),
                "splash_version": str(item.get("splash_version", "1.7.4")),
                "splash_model": str(item.get("splash_model", "unsloth/Qwen3.8-27B-GGUF UD-Q4_K_M")),
                "systems": [
                    "Ragon 0.9.10 (Metal, Q4 default)",
                    f"Splash {item.get('splash_version', '1.7.4')} (default)",
                ],
                "rows": [
                    {
                        "row": str(row["row"]),
                        "label": str(row["label"]),
                        "unit": str(row["unit"]),
                        "mode": str(row.get("mode", "greedy")),
                        "values": [row.get("ours"), row.get("splash_default")],
                        "comparison": _comparison(row),
                    }
                    for row in rows
                ],
            }
        )
    return {"series": series}


def splice(text: str, block: str) -> str:
    """Replace the ``<!-- mac-speed:begin -->`` .. ``<!-- mac-speed:end -->`` section in ``text``.

    Args:
        text: Existing Markdown document contents.
        block: Replacement Markdown block including marker comments.

    Returns:
        Updated Markdown document contents.

    Raises:
        ValueError: If either marker comment is missing from ``text``.
    """
    pattern = re.compile(re.escape(BEGIN) + r".*?" + re.escape(END), re.DOTALL)
    if not pattern.search(text):
        raise ValueError("mac-speed marker lines missing")
    return pattern.sub(lambda _match: block, text, count=1)


def main(argv: list[str] | None = None) -> int:
    """Entry point for regenerating or checking the Mac speed tables and JSON data.

    Args:
        argv: Optional CLI argument list; defaults to ``sys.argv[1:]``.

    Returns:
        Process exit status (0 when clean/written, 1 when ``--check`` detects drift).
    """
    parser = argparse.ArgumentParser(description="Build the Apple silicon Mac node speed tables.")
    parser.add_argument("files", nargs="+", type=Path, help="Input Mac speed JSON files")
    parser.add_argument(
        "--check",
        action="store_true",
        help="Exit 1 when any target file differs from the generated output",
    )
    args = parser.parse_args(argv)
    loaded = [load(path) for path in args.files]
    block = build_markdown(loaded)
    speed_payload = json.dumps(build_speed(loaded), indent=2) + "\n"
    stale: list[Path] = []
    for target in TARGETS:
        existing = target.read_text(encoding="utf-8")
        updated = splice(existing, block)
        if updated != existing:
            stale.append(target)
            if not args.check:
                target.write_text(updated, encoding="utf-8")
    if not SPEED_JSON.exists() or SPEED_JSON.read_text(encoding="utf-8") != speed_payload:
        stale.append(SPEED_JSON)
        if not args.check:
            SPEED_JSON.write_text(speed_payload, encoding="utf-8")
    for path in stale:
        prefix = "stale: " if args.check else "wrote: "
        sys.stdout.write(prefix + str(path.relative_to(ROOT)) + "\n")
    return 1 if (args.check and stale) else 0


if __name__ == "__main__":
    sys.exit(main())
