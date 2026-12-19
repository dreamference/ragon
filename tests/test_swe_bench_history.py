"""The SWE-bench history page: run checks, gross flips, the spread statement and the --check mode."""

from __future__ import annotations

import importlib.util
import json
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parent.parent
SPEC = importlib.util.spec_from_file_location(
    "swe_bench_history", ROOT / "scripts" / "swe_bench_history.py"
)
assert SPEC is not None and SPEC.loader is not None
history = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(history)


def run(resolved, **extra):
    base = {
        "date": "2026-11-01",
        "run": "r1",
        "build": "b",
        "engine": "e",
        "recipe": "x",
        "resolved": resolved,
    }
    return {**base, **extra}


def record(*runs, tasks=10):
    return {"name": "slice", "list": "l.txt", "tasks": tasks, "runs": list(runs)}


def test_a_run_missing_a_field_is_refused():
    broken = run(3)
    del broken["engine"]
    with pytest.raises(history.HistoryError, match="lacks 'engine'"):
        history.check_run(broken, record(broken))


def test_resolved_beyond_the_task_count_is_refused():
    with pytest.raises(history.HistoryError, match="resolves 11 of 10"):
        history.check_run(run(11), record())


def test_a_negative_or_non_integer_count_is_refused():
    for bad in (-1, "2", 1.5):
        with pytest.raises(history.HistoryError, match="timeouts is not a count"):
            history.check_run(run(3, timeouts=bad), record())
    history.check_run(run(3, timeouts=0, starved=0), record())


def test_a_flipped_task_name_with_a_slash_is_refused():
    with pytest.raises(history.HistoryError, match="flipped task name"):
        history.check_run(run(3, resolved_only=["a/b"]), record())
    history.check_run(run(3, resolved_only=["repo__x-1"]), record())


def test_flips_are_the_list_sizes_when_both_runs_record_them():
    previous = run(5, resolved_only=["a", "b"])
    current = run(5, resolved_only=["c"])
    assert history.gross_flips(current, previous) == 3


def test_flips_fall_back_to_the_count_difference_and_first_run_has_none():
    assert history.gross_flips(run(7), run(4, resolved_only=["a"])) == 3
    assert history.gross_flips(run(7), None) is None


def test_timeouts_cell_pluralises_and_says_when_starved_is_unchecked():
    assert history.timeouts_cell(run(1)) == "n/a"
    assert history.timeouts_cell(run(1, timeouts=1)) == "1 timeout, starved not checked"
    assert history.timeouts_cell(run(1, timeouts=2, starved=0)) == "2 timeouts, 0 starved"


def test_spread_statement_covers_one_run_unrecorded_and_ranged_flips():
    assert "One run so far" in history.spread_statement(record(run(3)))
    unknown = history.spread_statement(record(run(3), run(3)))
    assert "2 runs resolve 3 to 3 of 10; 0 gross flipped" in unknown
    same = history.spread_statement(record(run(3), run(5), run(7)))
    assert "resolve 3 to 7 of 10; 2 gross flipped tasks between its runs." in same
    ranged = history.spread_statement(record(run(3), run(4), run(8)))
    assert "1 to 4 gross flipped tasks" in ranged


def test_the_table_marks_the_first_run_and_counts_flips():
    lines = history.slice_table(record(run(3), run(5)))
    rows = [line for line in lines if line.startswith("| 2026")]
    assert rows[0].endswith("| first |")
    assert rows[1].endswith("| 2 of 10 |")


def point(monkeypatch, tmp_path, document):
    data = tmp_path / "runs.json"
    data.write_text(json.dumps(document), encoding="utf-8")
    monkeypatch.setattr(history, "DATA", data)
    monkeypatch.setattr(history, "PAGE", tmp_path / "out" / "page.md")
    return data


def test_load_refuses_a_path_an_address_or_an_account(monkeypatch, tmp_path):
    for leak in ("/" + "home/someone", "a@b.c", "10.0.0.1", "box.local"):
        document = {"slices": [], "method": leak}
        point(monkeypatch, tmp_path, document)
        with pytest.raises(history.HistoryError, match="path, address"):
            history.load()


def test_main_writes_the_page_and_check_fails_when_it_is_stale(monkeypatch, tmp_path, capsys):
    document = {"method": "M", "slices": [record(run(3), run(4))]}
    point(monkeypatch, tmp_path, document)
    assert history.main(["--check"]) == 1
    assert "page.md" in capsys.readouterr().err
    assert history.main([]) == 0
    assert history.PAGE.read_text(encoding="utf-8").endswith("## Method\n\nM\n")
    assert history.main(["--check"]) == 0
    history.PAGE.write_text("stale", encoding="utf-8")
    assert history.main(["--check"]) == 1
    assert "not what" in capsys.readouterr().err


def test_main_reports_a_bad_log_on_stderr_and_exits_one(monkeypatch, tmp_path, capsys):
    point(monkeypatch, tmp_path, {"method": "M", "slices": [record(run(99))]})
    assert history.main([]) == 1
    assert "resolves 99 of 10" in capsys.readouterr().err
