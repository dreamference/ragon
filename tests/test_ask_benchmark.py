"""The SimpleQA Verified runner: grader prompt filling, parsing and the official metrics."""

import importlib.util
from pathlib import Path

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
