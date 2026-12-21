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


def _write(tmp_path, name, text):
    path = tmp_path / name
    path.write_text(text, encoding="utf-8")
    return str(path)


def _flat(first, write, sess):
    return (
        '{"box": "b1", "prompt_set": "p1", "date": "d", "bars": '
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


def _rec313(machine, ttft, steady, conc):
    return json.dumps(
        {
            "machine_id": machine,
            "prompts_sha256": "abc",
            "date": "d",
            "bars": {
                "ttft_long_s": {"4096": 10.0, "32768": ttft},
                "steady_tok_s": {"all": steady},
                "concurrent_tok_s": {"1": 50.0, "4": conc},
            },
        }
    )


def test_313_records_handoff(tmp_path, capsys):
    prev = _write(tmp_path, "p.json", _rec313("m1", 20.0, 100.0, 200.0))
    cur = _write(tmp_path, "c.json", _rec313("m1", 21.5, 94.0, 199.0))
    assert WINDOWS.main([prev, cur, "--check"]) == 1
    out = capsys.readouterr().out
    assert "UNMEASURED" not in out
    assert "[row 32768]" in out and "[row 4]" in out
    assert out.count("FLAG") == 2


def test_313_unmatched_machine_is_unmeasured(tmp_path, capsys):
    prev = _write(tmp_path, "p.json", _rec313("m1", 20.0, 100.0, 200.0))
    cur = _write(tmp_path, "c.json", _rec313("m2", 21.5, 94.0, 199.0))
    assert WINDOWS.main([prev, cur, "--check"]) == 0
    out = capsys.readouterr().out
    assert out.count("UNMEASURED") == 3 and "unmatched" in out
