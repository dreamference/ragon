#!/usr/bin/env python3
"""Compare the desktop app's measured look with a table of wanted values.

The numbers come from desktop/electron/e2e/measure-look.e2e.ts, one JSON file per theme and surface:

    RAGON_MEASURE_DIR=/tmp/look E2E_HEADLESS=1 npm run e2e -- measure-look --workers=4   (in desktop/electron)
    python3 scripts/qa/desktop_look.py /tmp/look [--rows V003,N0] [--missed] [--markdown]

The table (scripts/qa/desktop_look.tsv) has five columns: row ids, surface, control, what is measured, the
wanted value. A sixth, "value; reason", names a value which was chosen over the wanted one. This is a tool and not a gate: a miss sets exit code 1, and nothing in CI runs it on the app.

Surface   light-<name> or dark-<name>; a bare name is the light one.
Control   tag, .class, [attribute=value], ::before, :text(start), separated by blanks for "inside";
          "@2" after a control takes its second match.
What      x y w h, count, text, any style property the probe writes, pad (four sides), line (the drawn
          top border: "none" or width and colour), most:<property> (the commonest value on the surface), var:<--name>,
          rule (the sheet's scroll-bar, focus and pressed rules, and its keyframes).
Wanted    a number, a colour, words; ">=30" and "<=30"; "~part" and "!part" for text which has or lacks a part.
Tolerance 1 px, or 5 % above 40 px; font size and weight exact; colours 3 per channel, translucent ones laid
          over the theme's page first; durations 20 ms.
"""

from __future__ import annotations

import argparse
import collections
import json
import pathlib
import re
import sys

TABLE = pathlib.Path(__file__).with_name("desktop_look.tsv")
PAGE = {"light": (255, 255, 255), "dark": (24, 24, 24)}
EXACT = {"fontSize": 0.05, "fontWeight": 0, "count": 0, "opacity": 0.02, "letterSpacing": 0.05}
SIDES = ("Top", "Right", "Bottom", "Left")


def colour(text: str, theme: str) -> tuple[float, float, float] | None:
    """The colour as it is drawn over the theme's page, or None when the text is not a colour."""
    text = text.strip()
    if text == "transparent":
        return PAGE[theme]
    if re.fullmatch(r"#[0-9a-f]{6}", text, re.I):
        rgb, alpha = [float(int(text[i : i + 2], 16)) for i in (1, 3, 5)], 1.0
    elif match := re.fullmatch(r"(rgba?|color)\((?:srgb )?([^)]*)\)", text):
        parts = [float(part) for part in re.split(r"[\s,/]+", match[2].strip())]
        rgb = [part * 255 for part in parts[:3]] if match[1] == "color" else parts[:3]
        alpha = parts[3] if len(parts) > 3 else 1.0
    else:
        return None
    return tuple(c * alpha + page * (1 - alpha) for c, page in zip(rgb, PAGE[theme]))  # type: ignore[return-value]


def number(text: str) -> float | None:
    match = re.fullmatch(r"(-?[\d.]+(?:e-?\d+)?)(px|ms|s|%)?", str(text).strip())
    return None if not match else float(match[1]) * (1000 if match[2] == "s" else 1)


def matches(els: list[dict], place: int, simple: str) -> bool:
    el = els[place]
    if simple.startswith("::"):
        return el["t"] == simple
    for part in re.findall(r"\.[\w-]+|\[[^\]]+\]|:text\([^)]*\)|^[\w-]+", simple):
        if part[0] == ".":
            good = part[1:] in el["c"].split()
        elif part[0] == "[":
            name, _, value = part[1:-1].partition("=")
            good = name in el["a"] and (not value or el["a"][name] == value.strip('"'))
        elif part[0] == ":":
            good = el["x"].startswith(part[6:-1])
        else:
            good = el["t"] == part
        if not good:
            return False
    return True


def inside(els: list[dict], place: int, outer: int) -> bool:
    while place > outer:
        place = els[place]["p"]
    return place == outer


def find(els: list[dict], selector: str) -> list[int]:
    """The places of the matching elements; "a @2 b" is every b inside the second a."""
    if match := re.fullmatch(r"(.+) @(\d+)(?: (.+))?", selector):
        hits = find(els, match[1])
        if len(hits) < int(match[2]):
            return []
        only = hits[int(match[2]) - 1]
        return (
            [place for place in find(els, match[3]) if inside(els, place, only)]
            if match[3]
            else [only]
        )
    steps = re.findall(r"(?:\[[^\]]*\]|\([^)]*\)|[^\s\[(])+", selector)
    hits = []
    for place in range(len(els)):
        if not matches(els, place, steps[-1]):
            continue
        left, up = len(steps) - 2, els[place]["p"]
        while left >= 0 and up >= 0:
            left -= matches(els, up, steps[left])
            up = els[up]["p"]
        if left < 0:
            hits.append(place)
    return hits


def round_ends(el: dict, radius: str) -> bool:
    size = number(radius) or 0
    return radius.endswith("%") and size >= 50 or size >= min(el["r"][2:]) / 2 > 0


def measure(shot: dict, selector: str, what: str) -> str | None:
    """The measured value as text; None when the control is not on the surface."""
    els = shot["els"]
    if what.startswith("var:"):
        return shot["vars"].get(what[4:])
    if what == "rule":
        return " ".join(shot["rules"])
    hits = find(els, selector) if selector != "*" else list(range(len(els)))
    if what == "count":
        return str(len(hits))
    if what.startswith("most:"):
        seen = collections.Counter(
            els[i]["s"][what[5:]] for i in hits if els[i]["x"] and els[i]["t"][0] != ":"
        )
        return seen.most_common(1)[0][0] if seen else None
    if not hits:
        return None
    el = els[hits[0]]
    style = el["s"]
    if what in "xywh":
        return str(el["r"]["xywh".index(what)])
    if what == "text":
        return el["x"]
    if what == "pad":
        return " ".join(style["padding" + side] for side in SIDES)
    if what == "line":
        clear = (
            style["borderTopStyle"] == "none"
            or number(style["borderTopWidth"]) == 0
            or re.search(r"(, |/ )0\)$", style["borderTopColor"])
        )
        return "none" if clear else f"{style['borderTopWidth']} {style['borderTopColor']}"
    if what == "borderTopLeftRadius" and round_ends(el, style[what]):
        return "9999px"
    if what == "placeholder-text":
        return el["a"].get("placeholder", "")
    return str(el.get(what, style.get(what, el["a"].get(what, ""))))


def same(wanted: str, got: str | None, what: str, theme: str) -> bool:
    if got is None:
        return False
    if wanted[:2] in (">=", "<="):
        have, limit = number(got), number(wanted[2:])
        return (
            have is not None
            and limit is not None
            and (have >= limit if wanted[0] == ">" else have <= limit)
        )
    if "Duration" in what:
        return all(abs((number(one) or 0) - (number(wanted) or 0)) <= 20 for one in got.split(","))
    if wanted[0] in "~!":
        return (wanted[1:] in got) == (wanted[0] == "~")
    split = r"\s+(?![^(]*\))"
    asked, found = re.split(split, wanted), re.split(split, got)
    if len(asked) != len(found):
        return wanted == got
    for one, other in zip(asked, found):
        ink, drawn = colour(one, theme), colour(other, theme)
        size, seen = number(one), number(other)
        if ink and drawn:
            good = all(abs(a - b) <= 3.01 for a, b in zip(ink, drawn))
        elif size is not None and seen is not None:
            near = EXACT.get(what, max(1.0, abs(size) * 0.05) if abs(size) > 40 else 1.0)
            good = abs(size - seen) <= near + 1e-6
        else:
            good = one == other
        if not good:
            return False
    return True


def read_table(path: pathlib.Path = TABLE) -> list[tuple[list[str], str, str, str, str, str]]:
    lines = []
    for line in path.read_text(encoding="utf-8").splitlines():
        if line.strip() and not line.startswith("#"):
            rows, surface, control, what, wanted, kept = [*line.split("\t"), ""][:6]
            lines.append(
                (
                    rows.split(","),
                    surface
                    if surface.startswith("dark-")
                    else "light-" + surface.removeprefix("light-"),
                    control,
                    what,
                    wanted,
                    kept,
                )
            )
    return lines


def compare(
    folder: pathlib.Path, table: list[tuple[list[str], str, str, str, str, str]]
) -> list[dict]:
    shots: dict[str, dict | None] = {}
    results = []
    for rows, surface, control, what, wanted, kept in table:
        if surface not in shots:
            file = folder / f"{surface}.json"
            shots[surface] = json.loads(file.read_text(encoding="utf-8")) if file.exists() else None
        shot = shots[surface]
        got = measure(shot, control, what) if shot else None
        good = same(wanted, got, what, surface.split("-")[0])
        if shot and what == "borderTopLeftRadius" and got == "9999px":  # both draw round ends
            good = round_ends(shot["els"][find(shot["els"], control)[0]], wanted)
        value, _, reason = kept.partition("; ")
        if not good and reason and same(value, got, what, surface.split("-")[0]):
            good, wanted = True, f"{wanted}, {value} chosen: {reason}"
        results.append(
            {
                "rows": rows,
                "surface": surface,
                "control": control,
                "what": what,
                "wanted": wanted,
                "measured": got,
                "met": good,
            }
        )
    return results


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=(__doc__ or "").splitlines()[0])
    parser.add_argument("folder", type=pathlib.Path)
    parser.add_argument("--table", type=pathlib.Path, default=TABLE)
    parser.add_argument(
        "--rows", default="", help="only these row ids (beginnings, comma separated)"
    )
    parser.add_argument("--missed", action="store_true", help="only the values which are not met")
    parser.add_argument("--markdown", action="store_true")
    args = parser.parse_args(argv)
    wanted = tuple(row for row in args.rows.split(",") if row)
    results = [
        r
        for r in compare(args.folder, read_table(args.table))
        if not wanted or any(row.startswith(wanted) for row in r["rows"])
    ]
    sep = " | " if args.markdown else "\t"
    if args.markdown:
        print(
            "| row | surface | control | what | wanted | measured | |\n|---|---|---|---|---|---|---|"
        )
    for r in results:
        if args.missed and r["met"]:
            continue
        cells = [
            " ".join(r["rows"]),
            r["surface"],
            r["control"],
            r["what"],
            r["wanted"],
            str(r["measured"])[:160],
            "met" if r["met"] else "MISSED",
        ]
        print(f"| {sep.join(cells)} |" if args.markdown else sep.join(cells))
    missed = sum(not r["met"] for r in results)
    print(f"{len(results) - missed} of {len(results)} values met", file=sys.stderr)
    return 1 if missed else 0


if __name__ == "__main__":
    sys.exit(main())
