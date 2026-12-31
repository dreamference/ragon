"""The verdict's paired reading: one attempt of a task with one attempt, and HOLD first (#5423)."""

import importlib.util
import json
from pathlib import Path

import pytest

SCRIPT = Path(__file__).resolve().parent.parent / "scripts" / "swe_bench_verdict.py"
spec = importlib.util.spec_from_file_location("swe_bench_verdict", SCRIPT)
verdict = importlib.util.module_from_spec(spec)
spec.loader.exec_module(verdict)

# Large enough that a significant loss still sits inside the margin of 3 per 100.
IDS = [f"repo__r-{n}" for n in range(357)]


def write(path: Path, resolved, ids=IDS) -> Path:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(
        json.dumps({"results": {i: {"resolved": i in resolved} for i in ids}}), encoding="utf-8"
    )
    return path


def judge(tmp_path: Path, baseline: list, candidate: list, *extra: str) -> int:
    tasks = tmp_path / "slice.txt"
    tasks.write_text("\n".join(IDS) + "\n", encoding="utf-8")
    return verdict.main(
        ["--slice", str(tasks), "--baseline", *map(str, baseline)]
        + ["--candidate", *map(str, candidate), *extra]
    )


@pytest.mark.xfail(strict=True, reason="bug #5423: no HOLD before the margin verdict")
def test_a_significant_loss_inside_the_margin_is_held(tmp_path, capsys):
    base = write(tmp_path / "b.json", set(IDS[:200]))
    cand = write(tmp_path / "c.json", set(IDS[6:200]))  # 6 lost, 0 won: exact p = 0.03125
    assert judge(tmp_path, [base], [cand], "--json") == verdict.FAIL
    result = json.loads(capsys.readouterr().out)
    assert result["held"] is True and result["passed"] is False
    assert result["sign_p"] == pytest.approx(0.03125)


@pytest.mark.xfail(strict=True, reason="bug #5423: no HOLD before the margin verdict")
def test_the_hold_is_named_before_any_other_word(tmp_path, capsys):
    base = write(tmp_path / "b.json", set(IDS[:200]))
    cand = write(tmp_path / "c.json", set(IDS[100:200]))  # the margin test fails this one too
    assert judge(tmp_path, [base], [cand], "--alpha", "0.001") == verdict.FAIL
    assert capsys.readouterr().out.startswith("HOLD")


@pytest.mark.parametrize("lost,won", [(5, 0), (0, 6)])
def test_a_loss_that_is_not_significant_and_a_gain_are_not_held(tmp_path, capsys, lost, won):
    base = write(tmp_path / "b.json", set(IDS[won:200]))
    cand = write(tmp_path / "c.json", set(IDS[: 200 - lost]))
    assert judge(tmp_path, [base], [cand]) == verdict.PASS
    assert capsys.readouterr().out.startswith("PASS")


@pytest.mark.xfail(strict=True, reason="bug #5423: a second run's attempt silently replaces the first")
def test_a_task_that_two_runs_attempted_is_refused(tmp_path, capsys):
    base = write(tmp_path / "base" / "eval" / "1" / "grading.json", set(IDS[:200]))
    first = write(tmp_path / "one" / "eval" / "1" / "grading.json", set(IDS[10:200]))
    again = write(tmp_path / "two" / "eval" / "1" / "grading.json", set(IDS[:10]), IDS[:10])
    runs = [first.parents[2], again.parents[2]]
    assert judge(tmp_path, [base.parents[2]], runs) == verdict.ERROR
    assert IDS[0] in capsys.readouterr().err


def test_shards_and_regrades_stay_one_attempt(tmp_path):
    base = write(tmp_path / "b.json", set(IDS[:200]))
    one = write(tmp_path / "one" / "eval" / "1" / "grading.json", set(), IDS[:180])
    write(tmp_path / "one" / "eval-new" / "1" / "grading.json", set(IDS[:180]), IDS[:180])
    two = write(tmp_path / "two" / "eval" / "1" / "grading.json", set(IDS[180:200]), IDS[180:])
    assert judge(tmp_path, [base], [one.parents[2], two.parents[2]]) == verdict.PASS
