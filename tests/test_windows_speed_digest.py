"""Tests for scripts/qa/windows_speed_digest.py, imported by path (scripts/qa is not a package)."""

import importlib.util
import json
import math
import re
import subprocess
import sys
from pathlib import Path

import pytest


def _load():
    path = Path(__file__).resolve().parents[1] / "scripts" / "qa" / "windows_speed_digest.py"
    spec = importlib.util.spec_from_file_location("windows_speed_digest", path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


WINDOWS = _load()


ROWS = {"first_word_s": "32768", "writing_tps": "all", "sessions_tps": "4"}


def rep(first, write, sess, box="b1", prompts="p1", date="d"):
    """Synthetic report dict for the three bars; a bar may be anything, to test invalid values."""
    bars = {}
    if first is not None:
        bars["first_word_s"] = first
    if write is not None:
        bars["writing_tps"] = write
    if sess is not None:
        bars["sessions_tps"] = sess
    report = {"prompt_set": prompts, "date": date, "bars": bars, "rows": dict(ROWS)}
    if box is not None:
        report["box"] = box
    return report


def test_improving_all_ok():
    rows = WINDOWS.compare(rep(10.0, 100, 100), rep(9.0, 105, 95))
    assert [r["status"] for r in rows] == ["ok", "ok", "ok"]
    assert "FLAG" not in WINDOWS.digest_line(rep(10.0, 100, 100), rep(9.0, 105, 95))


def test_regressing_flags_every_worse_bar():
    rows = WINDOWS.compare(rep(10.0, 100, 100), rep(10.6, 94, 94))
    assert [r["status"] for r in rows] == ["FLAG", "FLAG", "FLAG"]


def test_exactly_five_percent_is_ok_just_over_is_flag():
    ok = WINDOWS.compare(rep(10.0, 100, 80), rep(10.5, 95, 76))
    assert [r["status"] for r in ok] == ["ok", "ok", "ok"]
    just_over = WINDOWS.compare(rep(10.0, 100, 80), rep(10.51, 94.9, 76))
    assert [r["status"] for r in just_over] == ["FLAG", "FLAG", "ok"]


def test_invalid_bar_value_unmeasured_with_reason_others_compared():
    cases = [None, 0, -5, "10.0", True, math.nan]
    for bad in cases:
        previous, current = rep(bad, 100, 100), rep(9.0, 94, 100)
        rows = WINDOWS.compare(previous, current)
        assert rows[0]["status"] == "UNMEASURED"
        assert rows[0]["reason"]
        assert rows[1]["status"] == "FLAG"
        assert rows[2]["status"] == "ok"


def test_unmatched_reports_all_unmeasured_unmatched_reason():
    previous = rep(10.0, 100, 100)
    for current in (
        rep(10.6, 94, 94, box="b2"),
        rep(10.6, 94, 94, prompts="p2"),
        rep(10.6, 94, 94, box=None),
    ):
        rows = WINDOWS.compare(previous, current)
        assert all(r["status"] == "UNMEASURED" for r in rows)
        assert all(r["reason"].startswith("unmatched") for r in rows)


def test_digest_line_unmeasured_flag_and_never_ok_word():
    unmeasured = WINDOWS.digest_line(rep(None, None, None), rep(10.0, 100, 100))
    assert "UNMEASURED" in unmeasured
    assert " ok" not in unmeasured
    regression = WINDOWS.digest_line(rep(10.0, 100, 100), rep(10.6, 94, 94))
    assert "FLAG" in regression


def test_main_check_exit_codes(tmp_path, capsys):
    previous = tmp_path / "previous.json"
    current = tmp_path / "current.json"
    previous.write_text(json.dumps(rep(10.0, 100, 100)), encoding="utf-8")
    current.write_text(json.dumps(rep(10.6, 94, 94)), encoding="utf-8")
    assert WINDOWS.main(["--check", str(previous), str(current)]) == 1
    assert "FLAG" in capsys.readouterr().out
    assert WINDOWS.main([str(previous), str(current)]) == 0
    assert "FLAG" in capsys.readouterr().out
    assert WINDOWS.main(["--check", str(current), str(previous)]) == 0


def _write(tmp_path, name, text):
    path = tmp_path / name
    path.write_text(text, encoding="utf-8")
    return str(path)


def _flat(first, write, sess):
    return (
        '{"box": "b1", "prompt_set": "p1", "date": "d", "rows": ' + json.dumps(ROWS) + ', "bars": '
        f'{{"first_word_s": {first}, "writing_tps": {write}, "sessions_tps": {sess}}}}}'
    )


def test_exact_5_percent_decimal_not_flagged_via_file(tmp_path, capsys):
    prev = _write(tmp_path, "p.json", _flat("1.234567890123456", 100, 100))
    cur = _write(tmp_path, "c.json", _flat("1.29629628462962880", 100, 100))
    assert WINDOWS.main([prev, cur, "--check"]) == 0
    assert "FLAG" not in capsys.readouterr().out


def test_over_5_percent_decimal_flagged_via_file(tmp_path, capsys):
    prev = _write(tmp_path, "p.json", _flat(10, 100, 100))
    cur = _write(tmp_path, "c.json", _flat(10, "94.999999999999999", 100))
    assert WINDOWS.main([prev, cur, "--check"]) == 1
    assert "FLAG" in capsys.readouterr().out


def test_missing_previous_file_is_unmeasured(tmp_path, capsys):
    cur = _write(tmp_path, "c.json", _flat(10, 100, 100))
    assert WINDOWS.main([str(tmp_path / "none.json"), cur, "--check"]) == 0
    out = capsys.readouterr().out
    assert out.count("UNMEASURED") == 3 and "unavailable" in out


def test_null_previous_is_unmeasured(tmp_path, capsys):
    prev = _write(tmp_path, "p.json", "null")
    cur = _write(tmp_path, "c.json", _flat(10, 100, 100))
    assert WINDOWS.main([prev, cur]) == 0
    assert capsys.readouterr().out.count("UNMEASURED") == 3


def _rec313(machine, ttft, steady, conc, rows=("4096", "32768"), sessions=("1", "4")):
    """A raw #313 arm: bars as maps; `ttft`/`conc` fill the 32768 and 4 rows, others are 10 and 50."""
    text = json.dumps(
        {
            "machine_id": machine,
            "prompts_sha256": "abc",
            "date": "d",
            "bars": {
                "ttft_long_s": {r: (ttft if r == "32768" else 10.0) for r in rows},
                "steady_tok_s": {"all": steady},
                "concurrent_tok_s": {s: (conc if s == "4" else 50.0) for s in sessions},
            },
        }
    )
    # a decimal given as text is written into the JSON as the number it spells, digit for digit
    return re.sub(r'"(\d+\.\d+|\d+e\d+)"(?!:)', r"\1", text)


def test_313_records_handoff(tmp_path, capsys):
    prev = _write(tmp_path, "p.json", _rec313("m1", 20.0, 100.0, 200.0))
    cur = _write(tmp_path, "c.json", _rec313("m1", 22.0, 94.0, 195.0))
    assert WINDOWS.main([prev, cur, "--check"]) == 1
    out = capsys.readouterr().out
    assert "UNMEASURED" not in out
    assert "[row 32768]" in out and "[row 4]" in out
    assert out.count("FLAG") == 2  # 20 -> 22 and 100 -> 94; 200 -> 195 passes


def test_313_exact_decimals_on_raw_arm(tmp_path, capsys):
    prev = _write(tmp_path, "p.json", _rec313("m1", "1.234567890123456", 100, 100))
    cur = _write(tmp_path, "c.json", _rec313("m1", "1.29629628462962880", 100, 100))
    assert WINDOWS.main([prev, cur, "--check"]) == 0
    prev = _write(tmp_path, "p2.json", _rec313("m1", 10, 100, 100))
    cur = _write(tmp_path, "c2.json", _rec313("m1", 10, "94.999999999999999", 100))
    assert WINDOWS.main([prev, cur, "--check"]) == 1


def test_313_selected_row_missing_is_unmeasured_never_another_row(tmp_path, capsys):
    prev = _write(tmp_path, "p.json", _rec313("m1", 20.0, 100.0, 200.0))
    cur = _write(
        tmp_path, "c.json", _rec313("m1", 20.0, 100.0, 200.0, rows=("4096",), sessions=("1",))
    )
    assert WINDOWS.main([prev, cur, "--check"]) == 0
    out = capsys.readouterr().out
    assert out.count("UNMEASURED") == 2 and "row 32768 missing in the current" in out
    assert "row 4 missing in the current" in out and "writing" in out


def test_313_selectors_are_applied_to_both_nights(tmp_path, capsys):
    prev = _write(tmp_path, "p.json", _rec313("m1", 20.0, 100.0, 200.0))
    cur = _write(tmp_path, "c.json", _rec313("m1", 20.0, 100.0, 200.0))
    args = [prev, cur, "--prompt-tokens", "4096", "--sessions", "1"]
    assert WINDOWS.main(args) == 0
    out = capsys.readouterr().out
    assert "[row 4096]" in out and "[row 1]" in out and "UNMEASURED" not in out
    # a row absent on both nights is unmeasured, not swapped for another
    assert WINDOWS.main([prev, cur, "--prompt-tokens", "8192"]) == 0
    assert "row 8192 missing in the previous and current" in capsys.readouterr().out


def test_313_unmatched_machine_is_unmeasured(tmp_path, capsys):
    prev = _write(tmp_path, "p.json", _rec313("m1", 20.0, 100.0, 200.0))
    cur = _write(tmp_path, "c.json", _rec313("m2", 21.5, 94.0, 199.0))
    assert WINDOWS.main([prev, cur, "--check"]) == 0
    out = capsys.readouterr().out
    assert out.count("UNMEASURED") == 3 and "unmatched" in out


def test_flat_scalar_without_row_provenance_is_unmeasured(tmp_path, capsys):
    # the selector-free scalar output of decode_speed.py --digest: no rows map
    for name in ("p.json", "c.json"):
        report = json.loads(_flat(10, 100, 100))
        del report["rows"]
        (tmp_path / name).write_text(json.dumps(report), encoding="utf-8")
    assert WINDOWS.main([str(tmp_path / "p.json"), str(tmp_path / "c.json"), "--check"]) == 0
    out = capsys.readouterr().out
    assert out.count("UNMEASURED") == 3 and "no row provenance" in out and " ok" not in out


def test_flat_scalar_rows_must_match_selection_on_both_nights(tmp_path, capsys):
    other = json.loads(_flat(10, 100, 100))
    other["rows"] = {"first_word_s": "1024", "writing_tps": "all", "sessions_tps": "1"}
    prev = _write(tmp_path, "p.json", json.dumps(other))
    cur = _write(tmp_path, "c.json", _flat(20, 100, 100))
    assert WINDOWS.main([prev, cur, "--check"]) == 0  # 10 -> 20 is not compared across rows
    out = capsys.readouterr().out
    assert "previous report is row 1024, not the selected 32768" in out
    assert "writing" in out and out.count("UNMEASURED") == 2
    # named selectors on both nights compare the same rows
    both = _write(tmp_path, "b.json", json.dumps(other))
    args = [prev, both, "--prompt-tokens", "1024", "--sessions", "1", "--check"]
    assert WINDOWS.main(args) == 0 and "UNMEASURED" not in capsys.readouterr().out


def test_313_overflowing_bar_is_unmeasured_other_bars_visible(tmp_path, capsys):
    prev = _write(tmp_path, "p.json", _rec313("m1", 20.0, 100.0, 200.0))
    cur = _write(tmp_path, "c.json", _rec313("m1", 20.0, "1e309", 200.0))
    assert WINDOWS.main([prev, cur, "--check"]) == 0
    out = capsys.readouterr().out
    assert "writing UNMEASURED (number out of range in the current report)" in out
    assert "first word [row 32768] 20 -> 20" in out and "sessions [row 4]" in out


def test_313_huge_integer_bar_is_unmeasured_not_a_crash(tmp_path, capsys):
    prev = _write(tmp_path, "p.json", _rec313("m1", 20.0, 100.0, 200.0))
    cur = _write(tmp_path, "c.json", _rec313("m1", 20.0, 10**310, 200.0))
    assert WINDOWS.main([prev, cur]) == 0
    assert "number out of range" in capsys.readouterr().out


@pytest.mark.parametrize(
    ("machine", "expected_bars"),
    [
        (
            "m1",
            [
                "first word [row 32768] 20 -> 20 s (-0.0 %) ok",
                "writing UNMEASURED (number out of range in the current report)",
                "sessions [row 4] 200 -> 200 tok/s (-0.0 %) ok",
            ],
        ),
        (
            "m2",
            [
                f"{label} UNMEASURED (unmatched: box differs (m1 v m2))"
                for label in ("first word", "writing", "sessions")
            ],
        ),
    ],
)
def test_313_integer_beyond_python_digit_limit(tmp_path, machine, expected_bars):
    prev = _write(tmp_path, "p.json", _rec313("m1", 20, 100, 200))
    raw = _rec313(machine, 20, "oversized", 200).replace('"oversized"', "1" + "0" * 4500)
    cur = _write(tmp_path, "c.json", raw)
    result = subprocess.run(
        [sys.executable, "-X", "int_max_str_digits=4300", WINDOWS.__file__, "--check", prev, cur],
        capture_output=True,
        text=True,
        check=False,
    )
    assert result.returncode == 0
    assert result.stderr == ""
    assert result.stdout == f"Windows speed d box {machine}: " + "; ".join(expected_bars) + "\n"


def test_unmatched_reports_ignore_overflowing_bars(tmp_path, capsys):
    prev = _write(tmp_path, "p.json", _rec313("m1", 20.0, 100.0, 200.0))
    cur = _write(tmp_path, "c.json", _rec313("m2", 20.0, 10**310, "1e309"))
    assert WINDOWS.main([prev, cur, "--check"]) == 0
    out = capsys.readouterr().out
    assert out.count("UNMEASURED") == 3 and "unmatched" in out and "out of range" not in out


def test_exponent_beyond_decimal_range_prints_digest_and_exits_2(tmp_path, capsys):
    prev = _write(tmp_path, "p.json", _rec313("m1", 20.0, 100.0, 200.0))
    cur = _write(tmp_path, "c.json", _rec313("m1", 20.0, "1e9999999999999999999", 200.0))
    assert WINDOWS.main([prev, cur, "--check"]) == 2
    captured = capsys.readouterr()
    assert captured.out.count("UNMEASURED") == 3 and "number out of range" in captured.out
    assert "out of range" in captured.err
