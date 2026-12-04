"""Checker for this desk task: asserts facts about the output, nothing about looks."""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[4]))

from tests.desk._checklib import PptxView, expect, resolve_output, run_checker

NORTH = [120, 135, 150, 142, 168, 175]
SOUTH = [95, 102, 110, 125, 131, 149]


def check(workdir: Path) -> list[str]:
    errors: list[str] = []
    out = resolve_output(workdir, "sales_chart.pptx")
    if out is None:
        return ["missing output file sales_chart.pptx"]
    v = PptxView(out)
    expect(
        errors,
        v.slide_count >= 2,
        f"expected a title slide and a chart slide, found {v.slide_count} slides",
    )
    charts = [c for i in range(v.slide_count) for c in v.slide_charts(i)]
    expect(errors, bool(charts), "no native chart found")
    found = {"north": False, "south": False}
    for chart in charts:
        for s in chart["series"]:
            name = s["name"].lower()
            if "north" in name and s["values"] == [float(x) for x in NORTH]:
                found["north"] = True
            if "south" in name and s["values"] == [float(x) for x in SOUTH]:
                found["south"] = True
    expect(errors, found["north"], "no chart series named North with 120,135,150,142,168,175")
    expect(errors, found["south"], "no chart series named South with 95,102,110,125,131,149")
    return errors


if __name__ == "__main__":
    raise SystemExit(run_checker(check))
