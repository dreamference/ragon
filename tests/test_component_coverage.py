"""Offline component totals from two small programs measured by coverage.py 7.17."""

import json
import subprocess
import sys
from pathlib import Path
from typing import Final

import pytest

ROOT: Final = Path(__file__).resolve().parents[1]
FIXTURE: Final = ROOT / "tests/coverage/python_branch.json"
COMMAND: Final = [sys.executable, str(ROOT / "scripts/coverage.py"), "table", "--python-json"]
MUTATION_REPORT: Final = ROOT / "tests/coverage/mutation_sample.json"


def test_mutation_score_drops_for_an_always_true_test(tmp_path):
    program = tmp_path / "shape.py"
    report = tmp_path / "mutation.json"
    scores = []
    for assertion in ("assert sides() == 3", "assert True"):
        outcomes = []
        for sides in (3, 4):
            program.write_text(f"def sides():\n    return {sides}\n\n{assertion}\n")
            run = subprocess.run([sys.executable, program], capture_output=True, check=False)
            outcomes.append(run.returncode)
        assert outcomes[0] == 0
        if outcomes[1]:
            assert outcomes[1] == 1
            assert b"AssertionError" in run.stderr
        data = {
            "schema": "coverage-run/1",
            "components": [
                {
                    "id": "py:accounts",
                    "mutation": {
                        "tool": "mutmut",
                        "scope": "sample",
                        "killed": int(outcomes[1] == 1),
                        "survived": int(outcomes[1] == 0),
                        "timeout": 0,
                    },
                },
            ],
        }
        report.write_text(json.dumps(data))
        output = subprocess.check_output(
            [*COMMAND[:-1], "--mutation-json", report, "--json"], text=True
        )
        components = {row["id"]: row for row in json.loads(output)["components"]}
        scores.append(components["py:accounts"]["mutation"]["score"])
    assert scores == [1.0, 0.0]


def rows(report: Path) -> dict:
    output = subprocess.check_output([*COMMAND, report, "--json"], text=True)
    return {row["id"]: row for row in json.loads(output)["components"]}


def test_real_branch_report_counts_files_and_paths_once():
    components = rows(FIXTURE)
    config = components["py:config"]
    # a.py ran the true return only (4/5 statements, 1/2 arcs).
    # sub/b.py called both returns (6/6 statements, 2/2 arcs).
    assert config["totals"] == {
        "lines": 11,
        "lines_covered": 10,
        "branches": 4,
        "branches_covered": 3,
    }
    first, second = config["files"]
    assert (first["uncovered_lines"], first["uncovered_branches"]) == ([4], [[2, 4]])
    assert (second["uncovered_lines"], second["uncovered_branches"]) == ([], [])
    assert components["py:accounts"]["totals"] is None
    assert config["mutation"] is None
    table = subprocess.check_output([*COMMAND, FIXTURE], text=True)
    assert "py:config\t2\t10/11 (90.9%)\t3/4 (75.0%)\tunknown" in table
    assert "py:accounts\t0\tunknown\tunknown\tunknown" in table


def test_line_only_report_preserves_unknown_and_path_boundaries(tmp_path):
    data = json.loads(FIXTURE.read_text())
    data["meta"]["branch_coverage"] = False
    file = next(iter(data["files"].values()))
    del file["missing_branches"]
    for key in list(file["summary"]):
        if "branch" in key:
            del file["summary"][key]
    data["files"] = dict.fromkeys(
        [
            "dreamference/release_signature.py",
            "dreamference/web_canvas.py",
            "dreamference/vllm_server/psi_watchdog.py",
            "dreamference/vllm_server/other.py",
            "dreamference/config_extra/foo.py",
            "website\\src\\page.py",
            "scripts/tool.py",
            "tests/test_script.py",
        ],
        file,
    )
    report = tmp_path / "report.json"
    report.write_text(json.dumps(data))
    components = rows(report)
    measured = {name for name, row in components.items() if row["totals"] is not None}
    assert measured == {
        "py:release-signature",
        "py:root",
        "py:host-safety",
        "py:vllm_server",
        "py:website",
        "py:scripts",
    }
    for name in measured:
        assert len(components[name]["files"]) == 1
        assert components[name]["totals"] == {
            "lines": 5,
            "lines_covered": 4,
            "branches": None,
            "branches_covered": None,
        }
        assert components[name]["files"][0]["uncovered_branches"] is None


def test_measured_zero_is_distinct_from_unknown(tmp_path):
    data = json.loads(FIXTURE.read_text())
    record = next(iter(data["files"].values()))
    record.update(
        summary=dict.fromkeys(
            ("num_statements", "covered_lines", "num_branches", "covered_branches"), 0
        ),
        missing_lines=[],
        missing_branches=[],
    )
    data["files"] = {"scripts/empty.py": record}
    report = tmp_path / "empty.json"
    report.write_text(json.dumps(data))
    table = subprocess.check_output([*COMMAND, report], text=True)
    assert "py:scripts\t1\t0/0 (n/a)\t0/0 (n/a)\tunknown" in table


def test_recorded_mutation_scores_are_per_component():
    command = [*COMMAND, FIXTURE, "--mutation-json", MUTATION_REPORT]
    output = subprocess.check_output(command, text=True)
    assert output.splitlines()[0].endswith("Can-it-fail (killed/sample)")
    for row in [
        "py:accounts\t0\tunknown\tunknown\t1/2 (50.0%)",
        "py:sandbox\t0\tunknown\tunknown\t0/2 (0.0%)",
        "rs:airgapped\t0\tunknown\tunknown\t3/4 (75.0%)",
        "rs:update\t0\tunknown\tunknown\t1/3 (33.3%)",
        "ts:signin\t0\tunknown\tunknown\t2/2 (100.0%)",
        "py:audit\t0\tunknown\tunknown\tunknown",
        "py:config\t2\t10/11 (90.9%)\t3/4 (75.0%)\tunknown",
    ]:
        assert row in output.splitlines()
    components = json.loads(subprocess.check_output([*command, "--json"], text=True))["components"]
    airgap = next(row for row in components if row["id"] == "rs:airgapped")
    assert airgap["class"] == "S"
    assert airgap["mutation"] == {
        "tool": "cargo-mutants",
        "scope": "sample",
        "killed": 2,
        "survived": 1,
        "timeout": 1,
        "sample": 4,
        "score": 0.75,
    }


def test_mutation_only_distinguishes_empty_from_missing(tmp_path):
    data = json.loads(MUTATION_REPORT.read_text())
    record = data["components"][0]
    record["mutation"].update(killed=0, survived=0, timeout=0)
    data["components"] = [record]
    report = tmp_path / "mutation.json"
    report.write_text(json.dumps(data))
    command = [*COMMAND[:-1], "--mutation-json", report]
    output = subprocess.check_output(command, text=True)
    assert "py:accounts\t0\tunknown\tunknown\t0/0 (n/a)" in output
    assert "rs:airgapped\t0\tunknown\tunknown\tunknown" in output
    components = json.loads(subprocess.check_output([*command, "--json"], text=True))["components"]
    scores = {row["id"]: row["mutation"] for row in components}
    assert scores["py:accounts"]["sample"] == 0
    assert scores["py:accounts"]["score"] is None
    assert scores["rs:airgapped"] is None


@pytest.mark.parametrize(
    ("change", "error"),
    [
        ("duplicate", "duplicate mutation measurement"),
        ("unknown", "unregistered mutation component"),
        ("boolean", "invalid coverage count"),
        ("wrong-tool", "invalid mutation tool or scope"),
        ("wrong-schema", "expected mutation input with schema coverage-run/1"),
    ],
)
def test_mutation_report_rejects_invalid_input(tmp_path, change, error):
    data = json.loads(MUTATION_REPORT.read_text())
    record = data["components"][0]
    if change == "duplicate":
        data["components"].append(record)
    elif change == "unknown":
        record["id"] = "py:unregistered"
    elif change == "boolean":
        record["mutation"]["killed"] = True
    elif change == "wrong-tool":
        record["mutation"]["tool"] = "cargo-mutants"
    else:
        data["schema"] = "coverage-run/0"
    report = tmp_path / "invalid.json"
    report.write_text(json.dumps(data))
    result = subprocess.run(
        [*COMMAND[:-1], "--mutation-json", report], capture_output=True, text=True, check=False
    )
    assert result.returncode == 2
    assert error in result.stderr
    assert not result.stdout
