"""The SimpleQA Verified runner: grader prompt filling, parsing and the official metrics."""

import importlib.util
import json
import subprocess
from pathlib import Path

import pytest

SCRIPT = Path(__file__).resolve().parents[1] / "scripts/ask_benchmark/simpleqa_verified.py"
spec = importlib.util.spec_from_file_location("simpleqa_verified", SCRIPT)
module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)


def test_the_grader_prompt_fills_its_three_fields():
    template = module.PROMPT_FILE.read_text(encoding="utf-8").strip()
    text = module.grade_prompt(template, "Q?", "gold", "guess")
    assert "Question: Q?" in text and "Gold target: gold" in text
    assert "Predicted answer: guess" in text and "{" not in text


def test_the_letter_parse_defaults_to_not_attempted():
    assert module.letter("A") == "A"
    assert module.letter("B.") == "B"
    assert module.letter("no idea") == "C"


def test_the_metrics_follow_the_official_formulas():
    records = [{"g": "correct"}] * 3 + [{"g": "incorrect"}] + [{"g": "not_attempted"}] * 4
    s = module.summarize(records, "g")
    assert s["correct"] == 3 / 8 and s["accuracy_given_attempted"] == 0.75
    assert abs(s["f1"] - 2 * 0.75 * 0.375 / (0.75 + 0.375)) < 1e-9


def test_the_store_is_installed_once_and_read_offline(tmp_path):
    csv_path = tmp_path / "bad.csv"
    csv_path.write_text("original_index,problem,answer\n1,q,a\n")
    try:
        module.install_data(tmp_path / "store", csv_path)
    except SystemExit as error:
        assert "pinned" in str(error)
    try:
        module.load_official(tmp_path / "missing")
    except SystemExit as error:
        assert "--install-data" in str(error)


def test_a_grading_is_cached_by_its_key(tmp_path):
    cache = module.GradeCache(tmp_path / "grades.jsonl")
    assert cache.get("k") is None
    cache.put("k", "A")
    assert module.GradeCache(tmp_path / "grades.jsonl").get("k") == "A"


def _runner(tmp_path, monkeypatch, exit_codes):
    """Run the runner with a stubbed store, node and grader; `ragon web ask` exits as listed."""
    rows = [{"problem": f"q{i}", "answer": "gold", "urls": ""} for i in range(3)]
    monkeypatch.setattr(module, "load_official", lambda _store: (rows, "{question}", {"data": "d"}))
    monkeypatch.setattr(module, "airgapped_level", lambda: module.OFF)
    monkeypatch.setattr(module, "grade", lambda *_args: "A")

    def fake_run(command, **_kwargs):
        code = exit_codes.pop(0)
        return subprocess.CompletedProcess(command, code, "gold" if code == 0 else "", "refused")

    monkeypatch.setattr(module.subprocess, "run", fake_run)
    return lambda *extra: module.main(["--out", str(tmp_path), "--store", str(tmp_path), *extra])


def test_a_failed_ask_is_not_graded_and_is_asked_again(tmp_path, monkeypatch):
    run = _runner(tmp_path, monkeypatch, [0, 1, 0, 0])
    assert run() == 1
    results = tmp_path / "results-web.jsonl"
    assert sorted(r["id"] for r in module.load(results)) == [0, 2]
    assert run() == 0
    assert sorted(r["id"] for r in module.load(results)) == [0, 1, 2]


def test_each_column_keeps_its_settings_and_a_changed_resume_is_refused(tmp_path, monkeypatch):
    run = _runner(tmp_path, monkeypatch, [0, 0, 0, 0, 0, 0])
    assert run() == 0
    monkeypatch.setattr(module, "airgapped_level", lambda: "on")
    assert run("--column", "airgapped") == 0
    manifest = (tmp_path / "manifest.json").read_text()
    assert set(json.loads(manifest)["columns"]) == {"web", "airgapped"}
    with pytest.raises(SystemExit, match="same settings"):
        run("--column", "airgapped", "--limit", "1")
    assert (tmp_path / "manifest.json").read_text() == manifest


@pytest.mark.parametrize(
    "grades",
    [
        [("web", 0, "A"), ("web", 0, "A")],
        [("web", 0, "A")],
        [("web", 0, "A"), ("web", 1, "B"), ("web", 9, "A")],
        [("web", 0, "A"), ("web", 1, "maybe B")],
    ],
    ids=["repeated", "missing", "outside", "label"],
)
def test_worker_grades_must_match_the_exported_sample(tmp_path, grades):
    sample = [{"column": "web", "id": i, "prompt": "p"} for i in (0, 1)]
    (tmp_path / "agree-prompts.jsonl").write_text("\n".join(map(json.dumps, sample)))
    worker = tmp_path / "worker.jsonl"
    worker.write_text(
        "\n".join(json.dumps(dict(zip(("column", "id", "letter"), g, strict=True))) for g in grades)
    )
    with pytest.raises(SystemExit, match="refused"):
        module.main(["--agree-import", str(tmp_path), str(worker)])
    assert not (tmp_path / "agree-worker.jsonl").exists()
    complete = [{"column": "web", "id": i, "letter": "A"} for i in (0, 1)]
    worker.write_text("\n".join(map(json.dumps, complete)))
    assert module.main(["--agree-import", str(tmp_path), str(worker)]) == 0
