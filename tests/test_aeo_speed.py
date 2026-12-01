"""Check the AEO speed dataset against its published evidence."""

import json
import re
from datetime import date
from pathlib import Path
from typing import Final

REPO: Final[Path] = Path(__file__).resolve().parents[1]


def test_speed_schema_provenance():
    """Every series carries its provenance and each result has a unit."""
    series = json.loads((REPO / "docs/speed.json").read_text(encoding="utf-8"))["series"]
    assert [group["id"] for group in series] == [
        "engine-comparison",
        "fan-out-policy",
        "sglang-single-stream",
    ]
    for group in series:
        assert date.fromisoformat(group["date"]).isoformat() == group["date"]
        for field in ("date_basis", "release", "method", "evidence"):
            assert group[field].strip()
        assert (REPO / group["evidence"]).is_file()
        assert group["columns"]
        assert group["rows"]
        for row in group["rows"]:
            assert row["label"].strip()
            assert row["unit"] in {"tok/s", "ms", "s", "turns"}
            assert len(row["values"]) == len(group["columns"])
            assert all(type(value) in {int, float} and value > 0 for value in row["values"])


def test_speed_schema_release_rows():
    """Retain all measured comparisons, including both rows favoring SGLang."""
    engine, fan_out, _ = json.loads((REPO / "docs/speed.json").read_text(encoding="utf-8"))[
        "series"
    ]
    notes = (REPO / "specs/DREAMFERENCE_RELEASE_0.9.7.md").read_text(encoding="utf-8")
    for group in (engine, fan_out):
        assert group["evidence"] == "specs/DREAMFERENCE_RELEASE_0.9.7.md"
        assert f"Version {group['release']}, cut day {group['date']}" in notes

    assert engine["columns"] == ["ragon-serve", "SGLang"]
    table = re.findall(
        r"^\| (.+?) \| ([\d.]+) \((?:spread )?([\d.]+) %\) "
        r"\| ([\d.]+) \(([\d.]+) %\) \| (.+?) \|$",
        notes,
        re.MULTILINE,
    )
    assert table
    assert [
        (row["label"], row["values"], row["spreads_pct"], row["comparison"])
        for row in engine["rows"][:-2]
    ] == [
        (
            label,
            [float(ragon), float(sglang)],
            [float(ragon_spread), float(sglang_spread)],
            comparison,
        )
        for label, ragon, ragon_spread, sglang, sglang_spread, comparison in table
    ]

    first_token, warm = engine["rows"][-2:]
    ragon, sglang = first_token["values"]
    assert first_token["unit"] == "s"
    assert first_token["approximate"] == [True, False]
    assert ragon > sglang
    assert f"worst time to a first token was about {ragon} s against SGLang's {sglang} s" in notes
    ragon, sglang = warm["values"]
    assert warm["unit"] == "turns"
    assert ragon < sglang
    assert (
        f"{ragon} of {warm['total']} turns were served warm against {sglang} of {warm['total']}"
        in notes
    )

    decode, wall_rate, wall_time, ttft = fan_out["rows"]
    before, after = decode["values"]
    assert f"decode span {before} to {after} tok/s ({decode['comparison']})" in notes
    before, after = wall_rate["values"]
    elapsed_before, elapsed_after = wall_time["values"]
    assert (
        f"wall-clock {before} to {after} tok/s ({wall_rate['comparison']}, wall {elapsed_before} to {elapsed_after} s)"
        in notes
    )
    before, after = ttft["values"]
    assert f"Time to a first token is unchanged ({before:.2f} s and {after:.2f} s)" in notes


def test_speed_schema_sglang_rows():
    """Keep SGLang's standalone decode and approximate prompt-reading figures."""
    sglang = json.loads((REPO / "docs/speed.json").read_text(encoding="utf-8"))["series"][2]
    assert sglang["evidence"] == "docs/models/overview.md"
    models = (REPO / sglang["evidence"]).read_text(encoding="utf-8")
    assert sglang["method"].removesuffix(".") in models.replace("`", "")
    assert sglang["columns"] == ["SGLang"]
    prose, code, json_output, prefill, long_prefill = sglang["rows"]
    for row in (prose, code, json_output):
        assert f"| {row['label']} | {row['values'][0]:.1f} |" in models
    for row in (prefill, long_prefill):
        assert row["unit"] == "tok/s"
        assert row["approximate"] == [True]
    assert (
        f"| Reading a prompt | ~{prefill['values'][0]:,} (a 13K-token prompt in 7.3 s; "
        f"~{long_prefill['values'][0]:,} at 116K tokens) |" in models
    )
