"""Tests for scripts/qa/windows_speed_digest.py, imported by path (scripts/qa is not a package)."""

import importlib.util
import json
import math
from pathlib import Path


def _load():
    path = Path(__file__).resolve().parents[1] / "scripts" / "qa" / "windows_speed_digest.py"
    spec = importlib.util.spec_from_file_location("windows_speed_digest", path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


WINDOWS = _load()


def rep(first, write, sess, box="b1", prompts="p1", date="d"):
    """Synthetic report dict for the three bars; a bar may be anything, to test invalid values."""
    bars = {}
    if first is not None:
        bars["first_word_s"] = first
    if write is not None:
        bars["writing_tps"] = write
    if sess is not None:
        bars["sessions_tps"] = sess
    report = {"prompt_set": prompts, "date": date, "bars": bars}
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
    assert WINDOWS.main(["--check", str(current), str(previous)]) == 0
